# Audio fixtures

Tones generated here with ffmpeg, not recordings: a 440 Hz sine, so the files
are a few KB and nobody's voice ends up in the repo. `audio_convert`'s tests
use them to prove the decoder, the downmix and the resampler do what the
provider needs.

| File | What it is |
|---|---|
| `voz.m4a` | AAC in MP4, 48 kHz **stereo**, 1.2 s |
| `voz.opus` | Opus in Ogg (what a phone's voice note is), 48 kHz mono, 1.2 s |
| `voz.ogg` | Vorbis in Ogg, 8 kHz mono, 0.4 s |
| `tono.flac` | FLAC, 8 kHz mono, 0.4 s |
| `tono.mp3` | MP3, 44.1 kHz mono, 1.2 s |

The commands, for anyone who has to rebuild them:

```sh
ffmpeg -f lavfi -i "sine=frequency=440:duration=1.2:sample_rate=48000" -ac 2 -c:a aac -b:a 32k voz.m4a
ffmpeg -f lavfi -i "sine=frequency=440:duration=1.2:sample_rate=48000" -ac 1 -c:a libopus -b:a 16k -f ogg voz.opus
ffmpeg -f lavfi -i "sine=frequency=440:duration=0.4:sample_rate=8000"  -ac 1 -c:a libvorbis -q:a 1 -f ogg voz.ogg
ffmpeg -f lavfi -i "sine=frequency=440:duration=0.4:sample_rate=8000"  -ac 1 -c:a flac -sample_fmt s16 tono.flac
ffmpeg -f lavfi -i "sine=frequency=440:duration=1.2:sample_rate=44100" -ac 1 -c:a libmp3lame -b:a 32k tono.mp3
```
