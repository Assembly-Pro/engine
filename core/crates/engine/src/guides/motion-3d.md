# Motion graphics: 3D layers

Flat layers placed in depth, seen through a camera. Use this for parallax,
fly-throughs and layered infographics; a 3D clip only for real models.
- 3D on: `layer.setSwitch {layers, switch: "threeD", value: true}`; then `transform/position` is `[x,y,z]`
  (z positive = farther), plus `transform/orientation`, `rotationX`, `rotationY`, `rotation`.
- Camera: `layer.newCamera {name, type: twoNode, zoom, position: [x,y,z], poi: [x,y,z]}`. With
  `zoom` = z distance to the plane z 0 that plane looks 1:1 (1920 wide: zoom 2666 at z -2666). Move it with
  `prop.animate` on `transform/position` and `transform/pointOfInterest`.
- Depth of field: `layer.cameraSettings {layer: cam, dof: true, aperture: 40-150}` then
  `camera.setFocusToLayer {camera, layer}` (or `camera.linkFocusToLayer` to keep it focused while things move).
- Rig: parent cards to a 3D `layer.newNull` to move them as one; `camera.orbitNull {layer: cam}` adds a null at
  the point of interest that orbits the camera when rotated.
- Lights: `layer.newLight {kind: Spot|Point|Parallel|Ambient, intensity, color, position, poi, coneAngle,
  castsShadows}` (`layer.lightSettings` to change). With no light, 3D layers show at full brightness; once there is one,
  only lit areas show: pair a key light with an Ambient (~30) or areas outside a spot go black. `light.controlWithCamera {layers, on: true}` makes a light follow the camera.
- Shadows: the light's `castsShadows: true` and the caster's `materialOptions/castsShadows` 1 (On); the layer behind
  receives them (`materialOptions/acceptsShadows`). `materialOptions/acceptsLights` false keeps a layer unlit.
- Per-character 3D text: `layer.enablePerChar3D {layer}`, then `layer.addTextAnimator {layer, property: "rotation"}`
  and animate `text/animators/animator/properties/rotationY`.
- Nested comps keep their 3D under the parent camera with `layer.setSwitch {switch: "collapse", value: true}`.
- Motion blur: `layer.setSwitch {switch: "motionBlur", value: true}` on fast layers.
- Check depth and layout from the side: `assistant.frameGrab {id: clip, view: top|left|front}` (orthographic 3D views: layer outlines in blue, the camera in yellow).
