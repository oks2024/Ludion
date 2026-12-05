"""skin-mannequin-feet: the skin mannequin with feet, a foot_l/foot_r joint under each lower leg.

Builds skin-mannequin.py with SKIN_MANNEQUIN_FEET set and exports it. The exporter writes joints
depth-first, so foot_l/foot_r follow their legs; the 11 base joints keep their names and parents (clips
bind by name). The glb is committed beside this script (Blender exports are not byte-stable across
processes); `ludion import` of it produces examples/gallery/meshes/skin-mannequin-feet.mesh.yaml,
gated by the drift test in crates/ludion-cli/tests/import.rs.

Run headless:  <pinned blender> -b --factory-startup --python skin-mannequin-feet.py -- skin-mannequin-feet.glb
Run over MCP:  set sys.argv = ["blender", "--", "<out.glb>"], then exec this file with __file__ set.
"""
import bpy

if bpy.app.version[:2] != (5, 2):
    raise SystemExit(f"skin-mannequin-feet.py is pinned to Blender 5.2, this is {bpy.app.version_string}")

import os
import runpy

base = os.path.join(os.path.dirname(os.path.abspath(__file__)), "skin-mannequin.py")
runpy.run_path(base, init_globals={"SKIN_MANNEQUIN_FEET": True, "__file__": base})
