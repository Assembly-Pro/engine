import React from "react";
import { Composition, AbsoluteFill, Audio, Html5Audio, Sequence, interpolate, staticFile, useCurrentFrame } from "remotion";
// a soundtrack fading in over 10 frames, and a sound effect at frame 30, 15 frames into its file, at half volume;
// a muted sound and one at volume 0 make no clip
const Scene = () => {
  const f = useCurrentFrame();
  return (<AbsoluteFill style={{ background: "#123" }}>
    <div style={{ color: "white", fontSize: 40, marginLeft: f * 2 }}>Beep</div>
    <Audio src={staticFile("tone.wav")} volume={(v) => interpolate(v, [0, 10], [0, 1], { extrapolateRight: "clamp" })} />
    <Audio src={staticFile("beep.wav")} muted />
    <Sequence from={45}><Audio src={staticFile("beep.wav")} volume={0} /></Sequence>
    <Sequence from={30} durationInFrames={15}><Html5Audio src={staticFile("beep.wav")} volume={0.5} startFrom={15} /></Sequence>
  </AbsoluteFill>);
};
export const RemotionRoot = () => (<Composition id="Main" component={Scene} durationInFrames={60} fps={30} width={320} height={180} />);
