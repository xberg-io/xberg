Synthetic mono silence, encoded as Opus in an Ogg container. Reproduce from
this directory with:

```sh
ffmpeg -f lavfi -i anullsrc=r=48000:cl=mono -t 0.1 -c:a libopus -b:a 16k \
  -map_metadata -1 -fflags +bitexact -f ogg silence-100ms.ogg
```
