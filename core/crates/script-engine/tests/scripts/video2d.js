// Canvas 2D drawImage(<video>): frame n of the attached footage drawn on the clip's 2D canvas.
let ctx, video;

export async function setup(api) {
  ctx = api.canvas.getContext('2d');
  video = document.createElement('video');
  video.src = 'clip.mp4';
  await video.play();
}

export function render() {
  ctx.drawImage(video, 0, 0, ctx.canvas.width, ctx.canvas.height);
}
