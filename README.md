# Mapsmith

A replacement for CodeWalker, written in Rust: fly around the whole GTA V map, open any
file in the game, and edit maps for FiveM and single player.

It isn't there yet. So far it reads the files a map is made of. The browser viewer in
`ui` is for checking those readers, not the final app.

## Roadmap

1. Read the base game's archives, using keys found in your own copy of the game.
2. Index the whole game folder, with DLC and updates overriding older files.
3. Desktop app with its own GPU renderer: load what's near the camera, swap detail
   levels with distance, and fly across the full map.
4. Select, move, add and delete entities, with undo and projects.
5. Collision, interiors, paths, navigation meshes and the archive explorer.

## What works

| Format | Read | Write |
|---|---|---|
| `.ydr` models | meshes, materials, embedded textures | no |
| `.ytd` textures | DXT1/3/5, BC4/5/7, uncompressed | export to `.dds` |
| `.ymap` placements | every field, using the schema inside the file | move, turn and scale entities |
| `.ytyp` types | every field, including MLO rooms and entities | no |
| `.rpf` archives | unencrypted, nested | yes, unencrypted |

Not yet: `.ybn` collision, `.yft`, `.ydd`, the base game's encrypted archives,
GTA V Enhanced files, skeletons, adding or deleting entities, and the desktop app.

## Get it

Every push builds a Windows program and the browser viewer. Open the latest run under
**Actions** and download `mapsmith-windows` or `mapsmith-viewer`.

    mapsmith info shell.ydr
    mapsmith json map.ymap
    mapsmith textures shell.ytd out
    mapsmith extract mod.rpf out
    mapsmith move in.ymap out.ymap 0 120.5 -30 12

The viewer is one HTML page. Open `.ydr`, `.ytd`, `.ymap` and `.ytyp` files in it
together. Files stay in your browser.

## Layout

- `crates/core`: file formats. No graphics or OS code.
- `crates/cli`: the command line tool.
- `crates/web`: the core compiled for the browser.
- `ui`: the viewer page, in plain HTML, CSS and JavaScript.

`cargo test` needs no game files. To run the readers over your own:
`MAPSMITH_SAMPLES=path/to/stream cargo test`.

## Credit

The file layouts were learned from [CodeWalker](https://github.com/dexyfex/CodeWalker)
by dexyfex and the people credited there. Mapsmith is separate and not affiliated with
Rockstar Games, Cfx.re or CodeWalker. It contains no game files or keys.
