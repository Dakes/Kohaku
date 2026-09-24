# Image fixtures

Made with ImageMagick and exiftool in `alpine:3`
(`apk add imagemagick imagemagick-jpeg exiftool`):

| File                   | Command                                                                                                                                |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `progressive-11mp.jpg` | `magick -size 4000x2790 gradient:blue-yellow -sampling-factor 4:4:4 -interlace JPEG -quality 85 progressive-11mp.jpg`                  |
| `progressive-12mp.jpg` | `magick -size 4000x3000 gradient:blue-yellow -sampling-factor 4:4:4 -interlace JPEG -quality 85 progressive-12mp.jpg`                  |
| `gps.jpg`              | `magick -size 64x48 xc:green -interlace none gps.jpg`, then `exiftool -GPSLatitude=48.1 -GPSLongitude=11.5 -Artist=SecretName gps.jpg` |
| `gps.png`              | `magick -size 64x48 xc:blue gps.png`, then `exiftool -GPSLatitude=48.1 -Artist=SecretName gps.png`                                     |
| `interlaced-24mp.png`  | `magick -size 6000x4000 gradient:red-blue -depth 8 -interlace PNG -define png:color-type=6 interlaced-24mp.png`                        |
| `anim.gif`             | `magick -size 10x10 xc:red anim.gif`                                                                                                   |
