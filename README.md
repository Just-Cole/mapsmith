# Mapsmith

A replacement for CodeWalker, written in Rust: fly around the whole GTA V map, open any
file in the game, and edit maps for FiveM and single player.

It isn't there yet. The desktop app flies around maps with streaming and detail levels.
It has been tried on FiveM style folders of loose files. Opening the base game's encrypted
archives is written and passes tests with made-up keys, but hasn't met a real game yet.
The browser viewer in `ui` is only for checking single files.

## Roadmap

1. Prove it on the full Legacy map, and fix what that turns up.
2. Shared parent textures, terrain blending, water and the finer points of DLC loading.
3. The app's interface: panels, search and file explorer.
4. Select, move, add and delete entities, with undo and projects.
5. Collision, interiors, paths, navigation meshes and the archive explorer.

## What works

| Format | Read | Write |
|---|---|---|
| `.ydr`, `.ydd`, `.yft` models | meshes, materials, embedded textures | no |
| `.ytd` textures | DXT1/3/5, BC4/5/7, uncompressed | export to `.dds` |
| `.ymap` placements | every field, using the schema inside the file | move, turn and scale entities |
| `.ytyp` types | every field, including MLO rooms and entities | no |
| `.rpf` archives | encrypted (untested on a real game) and not, nested | yes, unencrypted |

Not yet: `.ybn` collision,
GTA V Enhanced files (this targets Legacy), skeletons and adding or deleting entities.

## Get it

Every push builds a Windows program and the browser viewer. Open the latest run under
**Actions** and download `mapsmith-windows` or `mapsmith-viewer`.

Run `mapsmith-app` and choose a folder. Drag to look, WASD to fly, Q and E for down and up,
Shift for faster, scroll to change speed.

### Archive keys

Mapsmith doesn't include the game's keys, only fingerprints to recognise them by. It looks
for them in your own `GTA5.exe`. Newer versions of the game keep some of them hidden, so the
app then asks for `CodeWalker.Core.dll` from your copy of CodeWalker. It remembers the keys
in `%LOCALAPPDATA%\Mapsmith` and never writes to the game folder.

### Command line

`mapsmith` is the command line tool:

    mapsmith info shell.ydr
    mapsmith json map.ymap
    mapsmith textures shell.ytd out
    mapsmith extract mod.rpf out
    mapsmith move in.ymap out.ymap 0 120.5 -30 12

The viewer is one HTML page. Open `.ydr`, `.ytd`, `.ymap` and `.ytyp` files in it
together. Files stay in your browser.

## Layout

- `crates/core`: file formats. No graphics or OS code.
- `crates/app`: the desktop app, drawing with wgpu.
- `crates/cli`: the command line tool.
- `crates/web`: the core compiled for the browser.
- `ui`: the viewer page, in plain HTML, CSS and JavaScript.

`cargo test` needs no game files. To run the readers over your own:
`MAPSMITH_SAMPLES=path/to/stream cargo test`. To test streaming without the game, build a
pretend city from any folder of models: `cargo run --example test_city MODELS OUT`.

## Credit

The file layouts were learned from [CodeWalker](https://github.com/dexyfex/CodeWalker)
by dexyfex and the people credited there. Mapsmith is separate and not affiliated with
Rockstar Games, Cfx.re or CodeWalker. It contains no game files or keys.
The archive cipher and key fingerprints were first published by Neodymium (2015, MIT license)
in code CodeWalker includes.
