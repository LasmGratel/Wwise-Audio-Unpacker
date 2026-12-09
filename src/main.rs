mod bits;
mod ogg;
mod scan;
mod ww2ogg;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use rayon::prelude::*;

/// Unpack Wwise game audio (pck, wsp, bnk, wem) to Ogg Vorbis or WEM.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find all audio in Wwise files (pck, wsp, bnk, wem, ...) and save it as .ogg
    Unpack {
        #[command(flatten)]
        paths: Paths,
        /// Save the encoded .wem files instead of converting them to .ogg
        #[arg(long)]
        wem: bool,
    },
    /// Convert .wem files to .ogg
    Convert {
        #[command(flatten)]
        paths: Paths,
    },
}

#[derive(Args)]
struct Paths {
    /// Files or folders to process (folders are searched recursively)
    #[arg(default_value = "Game Files")]
    inputs: Vec<PathBuf>,
    /// Folder to write the results to
    #[arg(short, long, default_value = "Result")]
    output: PathBuf,
}

/// One audio file to write: `size` bytes at `offset` in `source`.
struct Job<'a> {
    source: &'a Path,
    offset: u64,
    size: u64,
    /// Embedded files get their RIFF size fixed, with this endianness.
    fix_riff_size: Option<bool>,
    name: String,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let (paths, to_ogg, only_wem) = match cli.command {
        Command::Unpack { paths, wem } => (paths, !wem, false),
        Command::Convert { paths } => (paths, true, true),
    };

    match run(&paths, to_ogg, only_wem) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Returns the number of files that failed.
fn run(paths: &Paths, to_ogg: bool, only_wem: bool) -> Result<usize> {
    let mut files = Vec::new();
    for input in &paths.inputs {
        collect_files(input, only_wem, &mut files).with_context(|| format!("can't read {}", input.display()))?;
    }

    let mut jobs = if only_wem {
        whole_files(&files)?
    } else {
        embedded_files(&files)?
    };
    if jobs.is_empty() {
        println!("No audio files found.");
        return Ok(0);
    }
    let extension = if to_ogg { "ogg" } else { "wem" };
    make_names_unique(&mut jobs, extension);

    fs::create_dir_all(&paths.output).with_context(|| format!("can't create {}", paths.output.display()))?;
    println!("Writing {} files to {}...", jobs.len(), paths.output.display());

    let failed = jobs
        .par_iter()
        .filter(|job| {
            let target = paths.output.join(format!("{}.{extension}", job.name));
            let result = extract(job).and_then(|data| {
                let data = if to_ogg { ww2ogg::convert(&data)? } else { data };
                fs::write(&target, data).context("can't write file")
            });
            if let Err(error) = &result {
                eprintln!("Failed: {} ({}): {error:#}", job.name, job.source.display());
            }
            result.is_err()
        })
        .count();

    println!(
        "Done! {} files written to {}.",
        jobs.len() - failed,
        paths.output.display()
    );
    if failed > 0 {
        println!("{failed} file(s) failed.");
        if to_ogg && !only_wem {
            println!("Files that aren't Vorbis can't be converted to .ogg, unpack to .wem to get them.");
        }
    }
    Ok(failed)
}

fn collect_files(path: &Path, only_wem: bool, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if !path.is_dir() {
        files.push(path.to_path_buf());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        let is_wem = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wem"));
        if path.is_dir() {
            collect_files(&path, only_wem, files)?;
        } else if !hidden && (is_wem || !only_wem) {
            files.push(path);
        }
    }
    Ok(())
}

fn file_stem(path: &Path) -> String {
    sanitize(&path.file_stem().unwrap_or_default().to_string_lossy())
}

/// Every file is a single .wem file.
fn whole_files(files: &[PathBuf]) -> Result<Vec<Job<'_>>> {
    files
        .iter()
        .map(|path| {
            let size = fs::metadata(path)
                .with_context(|| format!("can't read {}", path.display()))?
                .len();
            Ok(Job {
                source: path,
                offset: 0,
                size,
                fix_riff_size: None,
                name: file_stem(path),
            })
        })
        .collect()
}

/// Scans every file for embedded wave files.
fn embedded_files(files: &[PathBuf]) -> Result<Vec<Job<'_>>> {
    let scans: Vec<_> = files.par_iter().map(|path| scan::scan(path)).collect();
    let mut jobs = Vec::new();

    for (path, scan) in files.iter().zip(scans) {
        let found = scan.with_context(|| format!("can't read {}", path.display()))?;
        println!("{}: {} audio file(s)", path.display(), found.len());

        let file_size = fs::metadata(path)?.len();
        let stem = file_stem(path);
        // a file that is exactly one wave file keeps its own name
        let whole_file = matches!(&found[..], [only] if only.offset == 0 && only.size == file_size);

        for (i, embedded) in found.into_iter().enumerate() {
            let mut name = if whole_file {
                stem.clone()
            } else {
                format!("{stem}_{}", i + 1)
            };
            if let Some(label) = &embedded.label {
                name = format!("{name}~{}", sanitize(label));
            }
            jobs.push(Job {
                source: path,
                offset: embedded.offset,
                size: embedded.size,
                fix_riff_size: Some(embedded.big_endian),
                name,
            });
        }
    }
    Ok(jobs)
}

/// Appends " (2)", " (3)", ... to names that are already taken.
fn make_names_unique(jobs: &mut [Job], extension: &str) {
    // compare case-insensitively, file names are on Windows
    let mut taken = HashSet::new();
    for job in jobs {
        let base = job.name.clone();
        let mut n = 1;
        while !taken.insert(format!("{}.{extension}", job.name).to_lowercase()) {
            n += 1;
            job.name = format!("{base} ({n})");
        }
    }
}

/// Replaces characters that aren't allowed in file names.
fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect()
}

fn extract(job: &Job) -> Result<Vec<u8>> {
    let mut file = File::open(job.source).context("can't open file")?;
    file.seek(SeekFrom::Start(job.offset))?;
    let mut data = vec![0; job.size as usize];
    file.read_exact(&mut data).context("can't read file")?;

    if let Some(big_endian) = job.fix_riff_size {
        // the RIFF size is sometimes wrong in containers, the chunks tell the real size
        let riff_size = (job.size - 8) as u32;
        let bytes = if big_endian {
            riff_size.to_be_bytes()
        } else {
            riff_size.to_le_bytes()
        };
        data[4..8].copy_from_slice(&bytes);
    }
    Ok(data)
}
