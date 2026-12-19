# 2.5D motion graphics (the reference motion graphics app 3D layers)

V1 scope (product decision, 2026-11-14): everything the reference motion graphics app 3D layers can do, without extruded text or
logos. Flat layers placed in depth and seen through a camera: parallax, camera fly-throughs,
layered infographics. Real 3D (models, extrusion, editable scenes) is V2; one-off Three.js 3D
clips stay ([scene3d.md](scene3d.md)).

Motion graphics are the motion engine compositions inside the project ([graphics.md](graphics.md)), so
2.5D runs on the motion engine's Classic 3D renderer, which was checked frame by frame against the
reference motion graphics app (cameras, transforms, lights, materials, shadows, depth sorting; appa-motion
`crates/render/src/tests_ae_3d.rs`). This page is the item-4 audit of what the product exposes.

## Audit (2026-11-15)

Every row marked "yes" has an end-to-end test in `crates/engine/tests/podcast_two_and_half_d.rs`:
the graphic is built, rendered through the Program source and the visible effect is asserted
(not just that a property exists).

| The reference motion graphics app 3D feature | In APPA | How (Chat / `podcast.graphic.command`) | Test |
|---|---|---|---|
| 3D switch, Z position, orientation, X/Y/Z rotation | yes | `layer.setSwitch {switch: threeD}`, `transform/*` | all tests |
| One-node / two-node camera, zoom, presets | yes | `layer.newCamera {type, zoom, preset, position, poi}`, `layer.cameraSettings` | `two_node_camera_truck_gives_parallax_by_depth` |
| Depth of field (focus distance, aperture, blur level, iris) | yes | `layer.cameraSettings {dof, aperture, focusDistance}` | `depth_of_field_blurs_what_is_out_of_focus` |
| Set / Link Focus Distance to Layer, Link to Point of Interest | **new** | `camera.setFocusToLayer`, `camera.linkFocusToLayer`, `camera.linkFocusToPoi` (in a graphic `camera` must be named; only it is lock-checked, a locked focus layer is fine) | `camera_focus_and_light_rig_commands_run_in_a_graphic` |
| Camera tools (orbit, pan, dolly), Create Orbit Null | yes; **new** in Program | `camera.orbit`, `camera.pan`, `camera.dolly`, `camera.orbitNull` (in a graphic with no `layer` the wrapper names the active camera at `timeTicks`, so a locked camera refuses). Program: Tools panel Orbit / Track XY / Track Z Camera (Clip ▸ Motion ▸ Camera tools cycles; no C key, it stays the Razor); in Active Camera a drag previews live and commits one Undo | `camera_tools_move_the_active_camera_and_respect_its_lock`, ui `camera_tools_in_active_camera_move_the_camera_with_one_undo` |
| Lights: Parallel, Spot, Point, Ambient; intensity, colour, cone, feather, falloff | yes | `layer.newLight`, `layer.lightSettings` | `four_light_kinds_shade_3d_layers_and_accepts_lights_off_opts_out` |
| Light follows the camera | **new** | `light.controlWithCamera {layers, on: true}` (in a graphic the lights must be named; only they are lock-checked) | `camera_focus_and_light_rig_commands_run_in_a_graphic` |
| Shadows: casts / accepts (On, Only), darkness, diffusion | yes | light `castsShadows`; `materialOptions/castsShadows`, `acceptsShadows` | `shadows_fall_on_layers_behind_and_only_when_cast` |
| Material options: accepts lights, ambient, diffuse, specular, shininess, metal, light transmission | yes | `prop.set materialOptions/*` | `four_light_kinds_…` (accepts lights) |
| 3D nulls and parenting | yes | `layer.newNull` + 3D switch, `layer.setParent` | `null_parent_carries_3d_children_together` |
| Auto-orient towards camera | yes | `layer.autoOrient` | appa-motion tests |
| Precomps that keep their 3D (collapse transformations) | yes | `layer.setSwitch {switch: collapse}` | `collapsed_precomp_keeps_its_3d_under_the_parent_camera` |
| Per-character 3D text | yes | `layer.enablePerChar3D`, text animator `rotationX/Y` | `per_character_3d_text_turns_each_letter` |
| Motion blur in 3D (shutter angle/phase, samples) | yes | `layer.setSwitch {switch: motionBlur}`, `comp.settings` | `motion_blur_smears_a_fast_3d_layer` |
| 3D views (Top, Front, Left, Right, Back, Bottom) with layer outlines and the camera drawn | **new**: Chat, and the Program monitor (below) | `assistant.frameGrab {id: clip, view, time?}` (a `time` outside the clip is refused; with no `time` and the playhead off the clip it shows and reports the clip's first frame) | `frame_grab_shows_a_graphic_from_3d_views` |
| Program monitor 3D View menu (Active Camera, Front, Left, Top, Back, Right, Bottom, Custom View 1-3, Reset 3D View) | **new** | dropdown `program.view3d` over the picture while a 3D graphic is the top clip at the playhead; non-camera views render `podcast_graphics::view_frame(.., cam)`, the camera tools move the view (`view_move`), app state only (no edit, not saved) | `camera_tools_in_3d_views_move_only_the_view`, ui `views_3d_switch_and_move_without_editing` |
| Depth sorting, intersecting planes, 2D layers between 3D runs | yes | (renderer) | appa-motion `tests_ae_3d` (the reference motion graphics app frames) |
| Draft 3D | yes | `comp.setSwitch {switch: draft3d}` | appa-motion tests |

Not in V1 (gaps, in order of value):
- **3D gizmos in the Program monitor**: no 3D axis gizmo (local/world/view) or ground grid; 3D layers are
  moved in the timeline or by Chat. In non-camera views the 2D layer handles are off (the views are
  look-only plus the camera tools). Views are not saved with the project.
- Multi-view layouts (2 / 4 views).
- Advanced 3D renderer features (environment light, image-based lighting, PBR, models,
  extrusion): V2 with editable 3D.
- `view_frame`'s framing is the default view's (about the comp area): layers far behind (e.g. a
  backdrop at z 2000) can fall outside it. A `zoom` option would fix that. (Since 2026-11-19 it
  draws the graphic's footage layers, pictures and videos, instead of empty boxes:
  `side_views_draw_footage_layers_not_empty_boxes`.)

## Test pieces

Three pieces judge the result as a whole (projects + contact sheets, no video export), built
headlessly by `pieces/src/build.py` in the item folder
(the lane worktree's `pieces/` folder): a parallax explainer (cards in
depth, camera truck, depth of field linked to a card, spot light with soft shadows), a camera
fly-through title (words spaced in Z, motion blur, a light following the camera, per-character 3D
title) and a layered infographic (bars on a floor in a 3D null rig, orbit null, parallel light
shadows).
