# Mapsmith

A GTA V and FiveM map viewer and editor, written in Rust. Early days: it reads and
shows files, and can move things in a map from the command line.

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
