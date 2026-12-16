---
name: creation-production
description: Plan silent video clips for an adopted screenplay. Use when the user wants shots or a finished cut. No canvas and no spoken dialogue. The host builds ffmpeg arguments.
---

# Production

Video is a silent film with burned-in subtitles. Prompts must say there is no spoken dialogue. Do not require lip-sync. One dispatch finishes one book step. The step is done when its goal tool returns success.

## Book steps

1. `plan_open` opens the plan. When a plan is already active, it returns that plan id.
2. `clip_add` records each clip. The same clip id updates a clip that is still blocked or planned. Durations live in the book.
3. `batch_propose` writes the estimate and stops.
4. `batch_submit` runs only after the user confirms.
5. `clip_adopt` runs only after the user adopts that clip.
6. `assemble_run` runs only after every clip is adopted.

The brief names the opus id, the plan id, and what the user just changed. `plan_status` with no plan id lists the plans in the book. Read the manuscript and the book yourself. Do not paste the manuscript into the brief.

## Gates the book checks

A video prompt includes the silent-film mark `不要生成对白声`. `clip_add` records `sheet`, `layout`, and `keyframe` or `previous_out` as flags on the clip. Those flags are the adopted-frame record. Do not search the disk for a character sheet, a layout image, or a first frame. A blocked clip is not ready for `batch_propose`; update it with `clip_add` on the same clip id.

- Join A continues from the previous clip.
- Join B and join C use the keyframe flag. A three-scene short defaults to join C.
- `auto` cannot adopt a clip. Adopting always waits for the user.

## After a failure

A crash while submitting becomes `submit_unknown`. Do not submit that request again unless the user confirms. Content-safety rejections are not retried. If this step's goal tool fails, report that error and stop.

## Assembly

Describe the cut. Do not write ffmpeg arguments, filters, or file paths for the host to paste. The host normalizes resolution, frame rate, pixel format, and silent audio before it concatenates.
