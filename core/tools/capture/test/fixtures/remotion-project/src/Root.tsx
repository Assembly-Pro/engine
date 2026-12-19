import React from "react";
import { AbsoluteFill, Composition, useCurrentFrame } from "remotion";
const Box: React.FC<{ color: string }> = ({ color }) => {
  const f = useCurrentFrame();
  return (<AbsoluteFill style={{ background: "#000" }}><div id="box" style={{ position: "absolute", left: f * 4, top: 20, width: 40, height: 40, background: color }} /></AbsoluteFill>);
};
export const RemotionRoot: React.FC = () => (
  <>
    <Composition id="Wide" component={Box} durationInFrames={20} fps={30} width={320} height={180} defaultProps={{ color: "red" }} />
    <Composition id="Tall" component={Box} durationInFrames={10} fps={25} width={180} height={320} defaultProps={{ color: "blue" }} />
  </>
);
