# Using YouTube for technical reviews and references

Work in three steps when pulling evidence from YouTube:

1. **Find (`youtube_search`)** — batch up to 4 focused queries (`queries`) to compare channels or reviews at once. Never invent a video URL or ID; only use IDs and URLs returned by `youtube_search` or given by the person.
2. **Inspect (`youtube_inspect`)** — pull chapters, description links (GitHub repos, datasheets, schematics, blog posts), and the timestamped `[mm:ss]` transcript without downloading media. For long talks or reviews, pass `start_time` and `end_time` to focus on the relevant chapter, or `grep`/`read_file` the spilled transcript path when a full transcript is saved to disk.
3. **Look at the frame (`youtube_frames`)** — when the transcript or chapter says *"as you can see on this chart/table/PCB/thermal shot"* at a specific `[mm:ss]`, call `youtube_frames` with 1–6 exact timestamps to inspect the visual evidence instead of guessing from the narration.

When citing facts from a video, include the video link and the exact timestamp (`(04:12)` or `[04:12](https://www.youtube.com/watch?v=ID&t=252s)`) so the person can jump straight to that moment.

