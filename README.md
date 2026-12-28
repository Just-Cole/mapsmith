# Mapsmith

A replacement for CodeWalker, written in Rust: fly around the whole GTA V map, open any
file in the game, and edit maps for FiveM and single player.

It's early. It opens a real GTA V Legacy install, streams the map with detail levels, and can
select, move, turn, place, swap and delete objects, with undo. You can go inside an interior
(MLO) and edit its objects, rooms and doorways, and make its collision. It can also show your own MLO
or map folder on top of the game's map, and update the view whenever you export again.

**Keep a copy of anything you care about.** Saved maps are read back and checked before they
replace anything, and the first original is kept as `.bak`, but few people have used them in
the game yet.

## Roadmap

1. Prove it on more PCs, and fix what that turns up.
2. Normal maps, tree tints, better water, and the finer points of DLC loading.
3. The base game's own map collision, collision for props in ordinary maps, and MLO entity sets.
4. Paths, navigation meshes and the archive explorer.

## What works

| Format | Read | Write |
|---|---|---|
| `.ydr`, `.ydd`, `.yft` models | meshes, materials, embedded textures | export to `.glb` |
| `.ytd` textures | DXT1/3/5, BC4/5/7, uncompressed | export to `.dds` |
| `.ymap` placements | every field, using the schema inside the file | add, delete and change entities, or make a new map |
| `.ytyp` types | every field, including MLO rooms and entities | new types for your models; make and change MLOs, rooms, portals |
| `.ybn` collision | every shape, materials, and what's inside models | new files with materials and rooms |
| `.rpf` archives | encrypted and not, nested | yes, unencrypted |

Not yet: GTA V Enhanced files (this targets Legacy), and skeletons.

## Get it

Download **Mapsmith-Setup.exe** from the
[latest release](https://github.com/Just-Cole/mapsmith/releases/latest) and run it. It installs
for you only, without needing administrator rights. `Mapsmith.exe` on the same page is the
app by itself, if you'd rather not install.

Windows may warn that the publisher is unknown, because the program isn't signed. Choose
**More info**, then **Run anyway**.

Mapsmith looks for a new version when it starts and asks before updating. Start it with
`--no-update` to skip that.

### Using it

| | |
|---|---|
| Look, fly | drag with the right button; W A S D, Q and E for down and up, Shift for faster, scroll for speed |
| Select | click an object. Shift+click adds to it, and Shift+drag takes everything in a box |
| Move, rotate | 2 or 3, then drag the handles. X steps by 0.25 m and 15° |
| Add | pick a model on the left, then click the map |
| Drop, focus, duplicate, delete | G, F, Ctrl+D, Del |
| Go inside an MLO, come out | select it and press Enter, then Esc |
| Show collision | C |
| Undo, redo, save | Ctrl+Z, Ctrl+Y, Ctrl+S |

Maps that are loose files are saved where they are. New maps, and changed copies of the game's
own, go to a FiveM resource folder you choose. The game's folder is never written to.

### See your MLO in the map

Open your GTA V folder, then **On top**, **Add on top**, and pick your resource folder. If it has
a `.ymap`, the view goes straight to it. If it doesn't, find your model under **Models** and
click the map to place it. Files in that folder win over the game's own, and when they change
the view updates by itself within a few seconds. The folder is remembered for next time.

`Mapsmith.exe "C:\path\to\GTA V" --on-top C:\server\resources\my_mlo` does the same.

### Build and edit MLOs

Select an interior and press Enter, or choose **Edit inside**. Now clicks select what's inside
it, and models you place go into it. The **Inside** tab lists its rooms and doorways (portals):
pick one to drag its handles or type its size. To start a new one, stand where it should go,
type a name under **Maps** and choose **Add MLO**.

**Make collision** makes walls and floors solid, following the shape of every object whose model
isn't solid already, with materials guessed from the texture names. Save writes the `.ytyp`,
`.ymap`, `.ybn` and `fxmanifest.lua` to your resource folder.

For something very detailed, simple collision made in Blender is still kinder to the game. The
`.ybn` files have been read back with CodeWalker's code but are new to the game itself, so try
them on a test server first.

### Let an AI edit

Mapsmith includes an [MCP](https://modelcontextprotocol.io) server, so Claude and other AI apps can
search the game's models, edit maps, build interiors (MLOs) out of existing pieces, take models
out for Blender, and look at pictures of the result. Try "build me a small garage MLO at
these coordinates, using the game's own props".

1. Open your GTA V folder in Mapsmith once, so it knows where the game is.
2. Choose **On top**, then **Copy AI setup**.
3. In the Claude desktop app, open **Settings**, **Developer**, **Edit Config**, paste it in, and restart the
   app completely. For Claude Code, run this in Command Prompt instead:

       claude mcp add --scope user mapsmith -- "%LOCALAPPDATA%\Programs\Mapsmith\Mapsmith.exe" --mcp

4. Tell the AI which resource folder to use, and add the same folder with **Add on top** to watch it work.

It writes only to that folder, reads every file back before keeping it, and can undo what it did.
It can make collision, but not new models. Interiors it makes have been read back with CodeWalker's code but are new to the
game itself, so try them on a test server first.

### If it's slow, or something is missing

**Report** has the draw distance and texture quality, and lists models and textures it couldn't
find. **Copy report** puts all of that on the clipboard, along with your graphics card and
speed, to paste into an issue. The first time it opens a game, it searches every texture file in
the background for textures the game doesn't say the location of, so some appear late.

### Archive keys

Mapsmith doesn't include the game's keys, only fingerprints to recognise them by. It looks
for them in your own `GTA5.exe`. Newer versions of the game keep some of them hidden, so the
app then asks for `CodeWalker.Core.dll` from your copy of CodeWalker. It remembers the keys
in `%LOCALAPPDATA%\Mapsmith` and never writes to the game folder.

### Command line

`mapsmith-cli.exe`, also on the release page:

    mapsmith-cli info shell.ydr
    mapsmith-cli json map.ymap
    mapsmith-cli textures shell.ytd out
    mapsmith-cli extract mod.rpf out
    mapsmith-cli move in.ymap out.ymap 0 120.5 -30 12

`mapsmith-viewer.html` on the release page is one HTML page. Open `.ydr`, `.ytd`, `.ymap` and `.ytyp` files in it
together. Files stay in your browser.

## Layout

- `crates/core`: file formats. No graphics or OS code.
- `crates/app`: the desktop app. The map is drawn with wgpu; the interface around it is the
  page in `crates/app/ui`.
- `crates/cli`: the command line tool.
- `crates/web`: the core compiled for the browser.
- `ui`: the viewer page, in plain HTML, CSS and JavaScript.

`cargo test` needs no game files. To run the readers over your own:
`MAPSMITH_SAMPLES=path/to/stream cargo test`. To test streaming without the game, build a
pretend city from any folder of models: `cargo run --example test_city MODELS OUT`. Push to a
branch called `ui-test` to click through the app on Windows and get screenshots.
`python tests/mcp.py MAPSMITH FOLDER EMPTY_FOLDER` works the AI server the way an AI app would, and the
`file check` job reads what Mapsmith writes with CodeWalker's code.

## Releasing

Raise `version` in `Cargo.toml` and push to `main`. GitHub tests it, builds it, publishes the
release, and checks that an older copy can update itself to it.

## Credit

The file layouts were learned from [CodeWalker](https://github.com/dexyfex/CodeWalker)
by dexyfex and the people credited there. Mapsmith is separate and not affiliated with
Rockstar Games, Cfx.re or CodeWalker. It contains no game files or keys.
The archive cipher and key fingerprints were first published by Neodymium (2015, MIT license)
in code CodeWalker includes.
