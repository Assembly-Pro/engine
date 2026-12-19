#!/usr/bin/env python3
"""Cut the person out of numbered PNG frames on this computer (Cut out subject step).

Reads frame-%06d.png from --input, writes the same frames with the background made transparent to --output.
The model is a local u2net human-segmentation ONNX file; nothing is downloaded. Errors are one JSON line on stderr.
"""
import argparse
import json
import os
import sys
from pathlib import Path

MEAN = (0.485, 0.456, 0.406)
STD = (0.229, 0.224, 0.225)


def fail(message):
    print(json.dumps(dict(status='error', message=message)), file=sys.stderr, flush=True)
    sys.exit(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--input', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--model', type=Path, required=True)
    parser.add_argument('--count', type=int, required=True)
    parser.add_argument('--softness', type=float, default=0.0)
    args = parser.parse_args()
    try:
        import numpy as np
        import onnxruntime as ort
        from PIL import Image, ImageFilter
    except ImportError as error:
        fail(f'The cutout Python is missing {error.name}; it needs numpy, pillow and onnxruntime')
    if not args.model.is_file():
        fail('The local person model is not installed. Nothing was downloaded.')
    if args.output.exists():
        fail('The output folder already exists')
    options = ort.SessionOptions()
    options.inter_op_num_threads = options.intra_op_num_threads = min(4, os.cpu_count() or 1)
    session = ort.InferenceSession(str(args.model), options, providers=['CPUExecutionProvider'])
    name = session.get_inputs()[0].name
    mean, std = np.array(MEAN, dtype='float32'), np.array(STD, dtype='float32')
    args.output.mkdir(parents=True)
    for index in range(args.count):
        frame = 'frame-%06d.png' % index
        path = args.input / frame
        if not path.is_file():
            fail(f'Input frame {index} is missing')
        with Image.open(path) as image:
            rgba = image.convert('RGBA')
        x = np.asarray(rgba.convert('RGB').resize((320, 320), Image.LANCZOS), dtype='float32')
        x = x / max(float(x.max()), 1e-6)
        x = ((x - mean) / std).transpose(2, 0, 1)[None].astype('float32')
        pred = session.run(None, {name: x})[0][0, 0]
        low, high = float(pred.min()), float(pred.max())
        pred = (pred - low) / max(high - low, 1e-6)
        mask = Image.fromarray((pred * 255).astype('uint8')).resize(rgba.size, Image.LANCZOS)
        if args.softness > 0:
            mask = mask.filter(ImageFilter.GaussianBlur(args.softness))
        # Keep transparency the frame already had (the area outside the shot).
        alpha = np.minimum(np.asarray(mask), np.asarray(rgba.getchannel('A')))
        rgba.putalpha(Image.fromarray(alpha))
        rgba.save(args.output / frame, compress_level=1)
    return 0


if __name__ == '__main__':
    sys.exit(main())
