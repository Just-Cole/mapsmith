"""Use Mapsmith's AI server the way an AI program does, and check what comes back.
    python tests/mcp.py MAPSMITH FOLDER_OF_MAPS EMPTY_FOLDER [PICTURES]"""
import base64, json, pathlib, shutil, subprocess, sys

exe, game, res = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3]).absolute()
pics = pathlib.Path(sys.argv[4]) if len(sys.argv) > 4 else None
p = subprocess.Popen([exe, "--mcp", game], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding="utf-8")
count = 0


def send(method, params=None):
    global count
    count += 1
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": count, "method": method, "params": params or {}}) + "\n")
    p.stdin.flush()
    r = json.loads(p.stdout.readline())
    assert r["id"] == count, r
    return r


def use(tool, bad=False, **a):
    r = send("tools/call", {"name": tool, "arguments": a})["result"]
    said = [c["text"] for c in r["content"] if c["type"] == "text"][-1]
    assert r.get("isError", False) == bad, f"{tool}: {said}"
    print(f"{tool}: {said[:230]}")
    for c in r["content"]:
        if c["type"] == "image" and pics:
            pics.mkdir(parents=True, exist_ok=True)
            (pics / f"{count}.jpg").write_bytes(base64.b64decode(c["data"]))
    return said if bad else json.loads(said)


r = send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}})["result"]
assert r["protocolVersion"] == "2025-06-18" and r["serverInfo"]["name"] == "mapsmith"
p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
names = [t["name"] for t in send("tools/list")["result"]["tools"]]
assert len(names) == len(set(names)) == 16, names
assert send("tools/call", {"name": "nope"})["error"]["code"] == -32602
assert send("nope")["error"]["code"] == -32601

# Edits need somewhere to go, and never the game's folder.
use("edit_map", bad=True, map="x", add=[{"model": "shell_ranch", "position": [0, 0, 0]}])
use("set_resource", bad=True, path=str(pathlib.Path(game).absolute() / "inside"))
use("set_resource", path=str(res))
found = use("search_models", text="shell")["models"]
assert any(m["name"] == "shell_ranch" for m in found)
use("search_models", bad=True)
ranch = use("model_info", name="shell_ranch")
assert ranch["size"][0] > 1 and ranch["triangles"] > 100
assert "shell_ranch" in use("model_info", bad=True, name="shell_rnch")

# A map: add, change, remove, undo.
m = use("edit_map", map="ty_test", add=[{"model": "shell_ranch", "position": [5000, 500, 20]}, {"model": "shell_office1", "position": [5040, 500, 20], "rotation": [0, 0, 90], "scale": 0.5}])
assert m["new_map"] and m["added_indexes"] == [0, 1] and (res / "stream/ty_test.ymap").exists()
use("edit_map", map="ty_test", change=[{"index": 1, "position": [5045, 505, 21]}], remove=[0])
l = use("read_map", map="ty_test")
assert l["count"] == 1 and l["objects"][0]["position"] == [5045, 505, 21] and l["objects"][0]["rotation"] == [0, 0, 90] and l["objects"][0]["scale"] == [0.5, 0.5]
use("undo")
assert use("read_map", map="ty_test")["count"] == 2
near = use("find_near", position=[5000, 500, 20], radius=60)
assert [o["model"] for o in near["objects"]] == ["shell_ranch", "shell_office1"] and near["objects"][0]["map"] == "ty_test"
use("edit_map", bad=True, map="ty_test", remove=[9])
use("edit_map", bad=True, map="ty_test", add=[{"model": "shell_ranch", "position": [0, 0]}])
use("edit_map", bad=True, map="../x", add=[{"model": "shell_ranch", "position": [0, 0, 0]}])

# An interior from existing models, placed and turned.
room = dict(name="main", min=[-8, -8, -4], max=[8, 8, 4])
i = use(
    "make_mlo", name="ty_place", position=[5000, 900, 30], rotation=[0, 0, 90], rooms=[room, dict(name="side", min=[8, -8, -4], max=[16, 8, 4])],
    # The first is given facing in, and has to be turned round.
    portals=[{"from": "main", "to": "limbo", "corners": [[-1, 8, -4], [1, 8, -4], [1, 8, 0], [-1, 8, 0]]}, {"from": "main", "to": "side", "position": [8, 0, -4], "width": 1, "height": 2, "heading": 270}],
    objects=[{"model": "shell_ranch", "position": [0, 0, 0], "room": "limbo"}, {"model": "shell_office1", "position": [3, 0, -2], "scale": 0.2}, {"model": "container_shell", "position": [12, 0, 0], "scale": 0.3}, {"model": "container_shell", "position": [8, 0, -3], "scale": 0.05, "portal": 1}],
)
assert [r["objects"] for r in i["rooms"]] == [1, 1, 1], i
assert any("now faces out" in n for n in i["check"]), i["check"]
manifest = (res / "fxmanifest.lua").read_text()
assert "DLC_ITYP_REQUEST" in manifest and "this_is_a_map" in manifest
r = use("read_mlo", name="ty_place")
assert r["portals"][0]["corners"][0] == [-1, 8, 0] and r["objects"][3]["portal"] == 1 and r["placed"][0]["rotation"] == [0, 0, 90]
use("make_mlo", bad=True, name="ty_place", position=[0, 0, 0], rooms=[room])
use("make_mlo", bad=True, name="ty_bad", position=[0, 0, 0], rooms=[room], portals=[{"from": "main", "to": "attic", "position": [0, 0, 0], "width": 1, "height": 1}])
assert not list(res.glob("stream/ty_bad*"))
e = use("edit_mlo", name="ty_place", add=[{"model": "shell_v16low", "position": [-4, -4, 0], "scale": 0.1, "rotation": [0, 30, 0]}], change=[{"index": 1, "room": "side"}], remove=[2])
assert [x["objects"] for x in e["rooms"]] == [1, 1, 1] and e["objects"] == 4
r = use("read_mlo", name="ty_place")
assert r["objects"][3]["rotation"] == [0, 30, 0] and r["objects"][2]["portal"] == 1, r["objects"]
# Dropping a room needs portals that don't use it.
use("edit_mlo", bad=True, name="ty_place", rooms=[room])
e = use("edit_mlo", name="ty_place", rooms=[room], portals=[{"from": "limbo", "to": "main", "position": [0, 8, -4], "width": 2, "height": 4, "heading": 180}])
assert [x["name"] for x in e["rooms"]] == ["limbo", "main"]
r = use("read_mlo", name="ty_place")
assert (r["portals"][0]["from"], r["portals"][0]["to"]) == (1, 0)
use("make_mlo", name="ty_copy", copy_of="ty_place", position=[5100, 900, 30])
assert use("search_models", interiors=True, text="ty_")["found"] == 2

# Making it solid: the whole thing, then with a floor of our own.
use("make_mlo", name="ty_solid", position=[5200, 900, 30], rooms=[room], objects=[{"model": "shell_office1", "position": [0, 0, 0]}])
g = use("make_collision", interior="ty_solid", all=True)
assert g["pieces"] > 100 and (res / "stream/ty_solid.ybn").read_bytes()[:5] == b"RSC7\x2b"
box = {"min": [-6, -6, -1], "max": [6, 6, 0], "material": "wood_solid_small", "rotation": [0, 0, 45]}
assert use("make_collision", interior="ty_solid", trace=False, keep=True, boxes=[box])["pieces"] == g["pieces"] + 1
assert "no material" in use("make_collision", bad=True, interior="ty_solid", boxes=[dict(box, material="cheese")])
use("make_collision", bad=True, interior="ty_solid", trace=False)
use("make_collision", bad=True, interior="shell_ranch")
use("look", interior="ty_solid", distance=25, pitch=-50, collision=True)
assert use("make_collision", interior="ty_solid", trace=False, boxes=[box])["pieces"] == 1
use("look", interior="ty_solid", distance=25, pitch=-50, collision=True)
use("look", interior="ty_solid", distance=25, pitch=-50)

# Taking a model out, and bringing one in.
x = use("export_model", name="shell_ranch")
glb = next(pathlib.Path(f) for f in x["saved"] if f.endswith(".glb")).read_bytes()
assert glb[:4] == b"glTF" and int.from_bytes(glb[8:12], "little") == len(glb)
ydr = next(pathlib.Path(f) for f in x["saved"] if f.endswith(".ydr"))
shutil.copy(ydr, res / "stream/ty_house.ydr")
use("edit_map", bad=True, map="ty_test", add=[{"model": "ty_house", "position": [0, 0, 0]}])
g = use("register_models")
assert [m["name"] for m in g["models"]] == ["ty_house"]
use("edit_map", map="ty_test", add=[{"model": "ty_house", "position": [5000, 560, 20]}])
use("register_models")

# Seeing it. Height read off the picture has to agree with where the thing is.
seen = use("look", interior="ty_place", heading=0, pitch=-30, probe=[[0.4, 0.6], [0, 0]])
assert seen["center_and_probes"][0]["model"] == "ty_place", seen
seen = use("look", target=[5000, 560, 20], distance=30, heading=45, pitch=-60)
assert seen["center_and_probes"][0]["model"] == "ty_house", seen
# Cutting away the roof finds what's under it.
over = dict(target=[5000, 500, 20], distance=40, pitch=-89)
roof = use("look", **over)["center_and_probes"][0]["position"][2]
floor = use("look", **over, cut=39)["center_and_probes"][0]["position"][2]
assert roof > 23 and floor < 21, (roof, floor)
inside = use("look", interior="ty_place", camera=[0, 0, -2], heading=180)
assert (inside["heading"], inside["pitch"]) == (270, 0), inside
use("look", bad=True)
print("changes:", len(use("status")["changes_that_can_be_undone"]))
p.stdin.close()
assert p.wait(20) == 0
print("PASS")
