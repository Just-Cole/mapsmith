using CodeWalker.GameFiles; using System; using System.IO; using System.Linq;
foreach (var f in args) {
  var b = File.ReadAllBytes(f);
  Console.WriteLine("== " + Path.GetFileName(f));
  foreach (var n in "test_types test_int test_place shell_office1 shell_ranch shell_office1_txd".Split()) JenkIndex.Ensure(n);
  if (f.EndsWith(".ytyp")) {
    var e = RpfFile.CreateResourceFileEntry(ref b, 2); b = ResourceBuilder.Decompress(b);
    var y = new YtypFile(); y.Load(b, e);
    Console.WriteLine($"name {y.NameHash} archetypes {y.AllArchetypes?.Length}");
    foreach (var a in y.AllArchetypes ?? new Archetype[0]) {
      Console.WriteLine($" {a.GetType().Name} {a.Hash} lod {a.LodDist} bb {a.BBMin} {a.BBMax} r {a.BSRadius} asset {a._BaseArchetypeDef.assetType} phys {a._BaseArchetypeDef.physicsDictionary}");
      if (a is MloArchetype m) {
        foreach (var r in m.rooms ?? new MCMloRoomDef[0]) Console.WriteLine($"  room {r.Index} '{r.RoomName}' {r._Data.bbMin}..{r._Data.bbMax} flags {r._Data.flags} portals {r._Data.portalCount} objects [{string.Join(",", r.AttachedObjects ?? new uint[0])}]");
        foreach (var p in m.portals ?? new MCMloPortalDef[0]) Console.WriteLine($"  portal {p._Data.roomFrom}->{p._Data.roomTo} [{string.Join(" ", p.Corners.Select(c => $"{c.X},{c.Y},{c.Z}"))}] objects [{string.Join(",", p.AttachedObjects ?? new uint[0])}]");
        foreach (var x in m.entities ?? new MCEntityDef[0]) Console.WriteLine($"  entity {x._Data.archetypeName} {x._Data.position} rot {x._Data.rotation} scale {x._Data.scaleXY} lod {x._Data.lodDist} {x._Data.lodLevel}");
      }
    }
    // Their writer, on what they read, must agree with itself too.
    var again = y.Save(); Console.WriteLine($"codewalker re-saved it: {again.Length} bytes");
  } else {
    var e = RpfFile.CreateResourceFileEntry(ref b, 2); b = ResourceBuilder.Decompress(b);
    var y = new YmapFile(); y.Load(b, e);
    Console.WriteLine($"name {y._CMapData.name} flags {y._CMapData.flags} content {y._CMapData.contentFlags} extents {y._CMapData.streamingExtentsMin}..{y._CMapData.streamingExtentsMax}");
    foreach (var x in y.AllEntities ?? new YmapEntityDef[0]) Console.WriteLine($"  {(x.IsMlo?"MLO":"entity")} {x._CEntityDef.archetypeName} {x.Position} exits {(x.MloInstance==null?0:x.MloInstance._Instance.numExitPortals)}");
  }
}
