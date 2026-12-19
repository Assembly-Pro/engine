import React from 'react';
import {AbsoluteFill, Composition, Still} from 'remotion';
const Card: React.FC = () => <AbsoluteFill style={{background: '#123'}}><div id="box" style={{width: 40, height: 40, background: '#4af'}} /></AbsoluteFill>;
export const RemotionRoot: React.FC = () => (<>
  <Composition id="Teaser" component={Card} durationInFrames={30} fps={30} width={320} height={180} />
  <Still id="Thumbnail" component={Card} width={640} height={360} />
</>);
