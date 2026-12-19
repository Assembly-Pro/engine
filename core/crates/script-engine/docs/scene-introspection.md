# Scene introspection and overrides

Read and change a running Three.js scene from Rust. Rust types: `src/scene.rs`. JS half:
`vendor/appa/scene.js`. Scripts need no changes: after `setup()` the host wraps
`Renderer.prototype.render` for every script that does not draw with the 2D canvas.

## Rust API

```rust
let outline = engine.scene_outline(frame)?;               // runs render(frame) without drawing
engine.set_overrides(Overrides::from_json(json)?)?;     // replaces all overrides
let img = engine.render(frame)?;                          // overrides applied at this frame
```

## Shot camera

The camera passed to the script's **last** `renderer.render(scene, camera)` call in a frame.
Calls whose first argument is not a `THREE.Scene` (post-processing quads) are ignored.
Scripts that draw through post-processing (`RenderPipeline` / `PostProcessing` with a TSL
`pass(scene, camera)`) work the same way: drawing the output quad makes the pass call
`renderer.render(scene, camera)`, so the outline still runs the quad and skips only scene draws.

## Outline

```json
{
  "shot_camera": "<id>",
  "objects": [
    {
      "id": "<id>", "name": "Box", "kind": "mesh", "three_type": "Mesh",
      "parent": "<id or null>", "children": ["<id>"],
      "position": [-1.5, 0, 0], "rotation": [0, 0, 0], "scale": [1, 1, 1], "visible": true,
      "materials": [{ "three_type": "MeshStandardMaterial", "color": "#3366ff", "roughness": 0.5,
                      "metalness": 0.1, "opacity": 1, "emissive": "#000000", "has_map": false }],
      "light": null,
      "camera": null
    }
  ]
}
```

- Objects are listed depth-first from the scene root. If the shot camera is not in the scene graph, it is appended at the end.
- `kind` is one of `scene`, `group`, `mesh`, `text`, `light`, `camera`, `other`. `text` means troika `isText` or a `TextGeometry` mesh.
- HTML labels (`CSS2DObject` / `CSS3DObject`) are kind `other` with
  `"label": {"renderer": "css2d" | "css3d", "text": "Earth\nplanet", "class_name": "label"}`
  (`text` is the element's visible text, lines joined with `\n`); `parent` is the object it is
  attached to. Other objects omit `label`. The helper draws them over the frame (`CLIP-CONTRACT.md`, "HTML labels").
- `light` (lights only): `color`, `intensity`, `ground_color` (hemisphere), `distance`, `decay` (point/spot), `angle`, `penumbra` (spot), `target` (world point, directional/spot). Fields that do not apply are `null`.
- `camera` (cameras only): `projection` (`perspective`/`orthographic`/`other`), `fov`, `aspect`, `near`, `far`, `zoom`, `world_position`, `direction` (unit world vector). Three.js cameras have no stored target, so the outline reports `direction`. Use the `camera.target` override to aim the camera.
- Position, rotation and scale are local. Rotation is in Euler radians, in the object's rotation order. Colors are sRGB `#rrggbb`.
- Values are what the script set for that frame. Overrides are never shown.
- `id` is the object's path from the scene: `scene`, then each level's `name` (or its Three.js type when unnamed), with `#k` for the k-th sibling sharing it, e.g. `scene/Group/Mesh`, `scene/Box#1`. A shot camera outside the scene is `camera`. Ids stay the same across loads and frames, including objects the script creates inside `render()`; renaming objects or reordering same-named siblings changes them. (Step 2 switched from Three.js uuids, which changed when objects were created in `render()`.)

## Overrides

```json
{ "overrides": [
  { "id": "<id>", "property": "material.color", "value": "#ff0000" },
  { "id": "<id>", "property": "position", "keys": [[0, [0, 0, 0]], [30, [1, 0, 0]]], "ease": "ease_in_out" }
] }
```

| property | value | notes |
|---|---|---|
| `position`, `rotation`, `scale` | `[x, y, z]` | local; rotation in radians |
| `visible` | `true`/`false` | steps, never blends |
| `material.color`, `material.emissive` | `"#rrggbb"` | |
| `material.roughness`, `material.metalness`, `material.opacity` | 0..1 | opacity < 1 also sets `transparent` |
| `light.color` | `"#rrggbb"` | |
| `light.intensity` | >= 0 | |
| `camera.fov` | (0, 179] | perspective cameras only |
| `camera.near`, `camera.far` | > 0 | |
| `camera.target` | `[x, y, z]` world | `lookAt`; applied after every other override in the frame |

- Each override has exactly one of `value` or `keys`. `keys` holds `[frame, value]` pairs, with frames strictly increasing.
- Before the first key, the first value holds. After the last key, the last value holds.
- `ease` is `linear` (the default) or `ease_in_out` (smoothstep, `3t^2 - 2t^3`). Colors blend per sRGB channel and round to 8 bits.
- Validation runs in Rust (`Overrides::from_json` / `set_overrides`) and covers types, ranges, key order and unknown fields. An id that does not exist fails the frame with `override target not found: <id> (<property>)`.

### How they apply (determinism)

Overrides apply inside each `renderer.render(scene, camera)` call, after the script's
`render(frame)` has set its own values, and are undone right after the draw. Nothing stays in
the scene graph, which has three effects:

- a frame depends only on the frame number and the override list;
- clearing the overrides gives back the original bytes exactly;
- the outline always shows the script's values (its `view` is the camera as drawn, overrides applied,
  so "Use composition camera" works on code scenes too).

Scene draws that three makes while drawing (shadow maps render the scene through each light's
shadow camera) are passed through untouched: the overrides are already on the objects, and the
light's camera is never taken for the shot camera (`camera` overrides would otherwise hit it).

Material overrides go to a private copy of that object's materials. The copy is refreshed from the originals on every draw. An override therefore never leaks to other meshes that share the material.
