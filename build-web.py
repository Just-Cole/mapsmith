#!/usr/bin/env python3
"""Pack the viewer into one page: dist/index.html.

Needs the wasm32-unknown-unknown Rust target. Any files given as arguments are
built in and opened at start:  ./build-web.py model.ydr model.ytd
"""
import base64, json, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parent
subprocess.run(["cargo", "build", "--release", "-p", "mapsmith-web", "--target", "wasm32-unknown-unknown"], cwd=root, check=True)
b64 = lambda p: base64.b64encode(pathlib.Path(p).read_bytes()).decode()
data = f'self.CORE_WASM={json.dumps(b64(root / "target/wasm32-unknown-unknown/release/mapsmith_web.wasm"))};'
if sys.argv[1:]:
    data += "self.SAMPLE=" + json.dumps([{"name": pathlib.Path(f).name, "data": b64(f)} for f in sys.argv[1:]]) + ";"
page = (root / "ui/index.html").read_text()
page = page.replace('<link rel="stylesheet" href="style.css">', "<style>\n" + (root / "ui/style.css").read_text() + "</style>")
page = page.replace('<script src="app.js"></script>', f"<script>{data}</script>\n<script>\n" + (root / "ui/app.js").read_text() + "</script>")
(root / "dist").mkdir(exist_ok=True)
(root / "dist/index.html").write_text(page)
print("dist/index.html,", len(page) // 1024, "KB")
