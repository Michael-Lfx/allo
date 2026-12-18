---
name: creation-production
description: Produce one episode from the bound screenplay. Use when the user wants reference images, segment videos, or a finished cut. No canvas. The host builds ffmpeg arguments and keeps model audio on.
---

# Production

One dispatch finishes one studio step. The step is done when its goal tool returns success. Spoken audio stays on. Subtitles are optional at export. Do not require lip-sync.

## Studio steps

1. `episode_upsert` binds an episode number to a script file that already exists.
2. `asset_extract` saves the characters, scenes, and props you read from that script. Include appearance, the default styling, any extra outfit as a styling, scene time and light, and at most three plot-critical props. Do not invent ids. Do not replace the default styling with a one-off outfit.
3. `segment_save` records one 8-15 second segment. Include the sub-shots in `description`, plus `atmosphere`, `video_prompt`, `scene`, `characters`, and `props`. `video_prompt` starts with the people and place, then one line per 3 seconds, and names references with `@`. The same number updates that segment.
4. `video_submit` queues one segment after the user confirms. `image_submit` queues one reference image the same way. A character image is a turnaround, a scene image is an empty set, and a prop image is one object on white. Use a picture prompt already stored on the card when it exists.
5. `export_submit` queues a concat of the primary takes after the user confirms.

`studio_status` lists episodes and open tasks. It does not include prompts. The brief names the opus id and what the user just changed. Read the manuscript yourself. Do not paste the manuscript into the brief.

## Reference images

Generated and uploaded images live under `素材/`. A video prompt may name them with `@`. The host resolves those names to reference slots. Do not put a public URL in the prompt.

## After a failure

A crash while submitting becomes `submission_unknown`. Do not submit that request again unless the user confirms. A download failure is recovered without a new charge. Content-safety rejections and insufficient credits are not retried.

## Assembly

Describe the cut. Do not write ffmpeg arguments, filters, or file paths for the host to paste. The host normalizes resolution, frame rate, and pixel format before it concatenates. No canvas.
