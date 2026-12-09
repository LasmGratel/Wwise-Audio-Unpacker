# Wwise Audio Unpacker
Unpack Wwise game audio files (pck, wsp, bnk, wem) from NieR Automata, NieR Replicant ver.1.22474487139, Bioshock Infinite and others to Ogg Vorbis or WEM.

It's a single program written in Rust with no external tools needed, so it runs on Windows, Linux and macOS.

File structure:

* Wwise-Audio-Unpacker
  * Result (Unpacked OGGs or WEMs)
  * Game Files (put pck, wsp, bnk, wem files here)
  * Tools (the unpacker, wwise-unpacker.exe)
  * Unpack to OGG.bat (run this after adding Wwise archives to get ogg files)
  * Unpack to WEM.bat (run this after adding Wwise archives to get wem files)
  * WEM to OGG.bat (run this after adding Wwise WEMs to get ogg files)

Download the latest zip from the [Releases](../../releases) page and extract it anywhere, or [build it yourself](#building).

You have to find pck, wsp, bnk etc. files containing game music, sfx, dialogues etc. and put them in the 'Game Files' folder. Keep in mind these are containers, inside each there could be either one or hundreds of audio files.

Find any containers you want to decode and copy them to the "Game Files" folder inside Wwise Unpacker, then simply run "Unpack to OGG.bat" and it will do all the work for you. You can also run "Unpack to WEM.bat" to get the files in encoded wem format, which you can play for example with foobar2000 using the vgmstream plugin.
Once finished you can find all decoded files inside the "Result" folder.

**Where to find game music**
Look for pck, wsp, bnk etc. files inside game folders. Look for large files, potentially with 'BGM', 'Music' in paths/names.

For Bioshock Infinite:
* BioShock Infinite\XGame\Content\Audio\Packed\Windows\Packs\CombinedStreaming_SFX.pck

For NieR Automata:
* NieRAutomata\data\sound\stream\BGM*.wsp
* NieRAutomata\data\sound\stream\708845993.wem (this one is already extracted and only needs to be converted to ogg)

For NieR Replicant:
* NieR Replicant ver.1.22474487139\data\sound\stream.pck
* NieR Replicant ver.1.22474487139\data\sound\stream2.pck

**Things you should know about the decoder:**

* Files are processed in parallel, but depending on the number and size of the files it can still take a while.
* Unpacked files are named after their container and their position in it, e.g. `BGM_3.ogg`. If the audio file has a marker, its name is added: `BGM_3~Marker.ogg`. A wem file on its own keeps its name.
* If two files would get the same name, ` (2)`, ` (3)`, ... is added to the name. Existing files in 'Result' are overwritten.
* Only Vorbis audio can be converted to ogg. Other audio (e.g. PCM or ADPCM) is reported as failed, use "Unpack to WEM.bat" to get it.
* The unpacker can be used for any game that uses Wwise audio, though it is tested with NieR and Bioshock games only.

## Command line

The .bat files run these commands. The input defaults to `Game Files` and the output to `Result`, both relative to the current folder.

```
wwise-unpacker unpack [INPUT]... [--output Result]        # find all audio and convert it to .ogg
wwise-unpacker unpack --wem [INPUT]... [--output Result]  # find all audio and save it as .wem
wwise-unpacker convert [INPUT]... [--output Result]       # convert .wem files to .ogg
```

Inputs can be files or folders, folders are searched recursively. Run `wwise-unpacker --help` for details.

## Building

Install [Rust](https://rustup.rs), then run in this folder:

```
cargo build --release
```

The program is built to `target/release/wwise-unpacker` (`.exe` on Windows). The .bat files look for it in the `Tools` folder first and then there.

## Releases

Pushing a version tag (e.g. `git tag v1.0.0 && git push origin v1.0.0`) makes GitHub Actions build the Windows exe and create a draft release with the ready-to-use zip. Check the draft on the Releases page and publish it. Keep the version in `Cargo.toml` in step with the tag, since `wwise-unpacker --version` shows it.

## Credits

This is a Rust rewrite of the tools the unpacker used to bundle:

* wavescan.bms QuickBMS script by AlphaTwentyThree, for finding audio files in containers
* [ww2ogg](https://github.com/hcs64/ww2ogg) by Adam Gashlin (hcs), for converting wem to ogg. The packed codebooks in `codebooks/` come from ww2ogg, under its BSD license: Copyright (c) 2002, Xiph.org Foundation; Copyright (c) 2009-2016, Adam Gashlin
* revorb by Jiri Hruska, for fixing the ogg granule positions
