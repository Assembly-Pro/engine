import React from 'react';
import {AbsoluteFill, Composition} from 'remotion';
const Pad: React.FC = () => (
  <AbsoluteFill style={{background: '#123', padding: '40px 120px'}}>
    <div style={{height: 100, background: '#4af'}} />
  </AbsoluteFill>
);
export const RemotionRoot: React.FC = () => <Composition id="Pad" component={Pad} durationInFrames={30} fps={30} width={640} height={360} />;
