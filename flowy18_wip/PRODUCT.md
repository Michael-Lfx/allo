# Product

## Register

product

## Users

Flowy 1.8 serves desktop users who want one native local-first workspace for conversations, files, shells, browsers, skills, scheduled automations, and local or cloud agent execution. Users may be technical or non-technical; they expect to state an outcome, monitor multi-task progress without micromanaging every tool call, inspect generated artifacts directly, and intervene cleanly when confirmation is required.

## Product Purpose

Flowy 1.8 turns user intent into visible, verifiable local desktop work inside a native GPUI application (`flowy-app` + `flowy-studio` + `flowy-ui`). The workspace pairs a persistent Chief Assistant thread with directory-backed Project Spaces, progressive timeline folding, a deliverables library and drawer, and focused modal workflows so users stay in flow while remaining in full control of local files and permissions.

## Brand Personality

Restrained, precise, alive.

Flowy 1.8 should feel like a calm, high-craft native desktop tool rather than a consumer chat toy or a web wrapper. At rest, warm-ink neutral surfaces keep reading density effortless. During interaction, controls respond immediately with crisp geometry, consistent keyboard focus, and short directional motion.

## Anti-references

- Consumer chat styling that hides tools, workspace directories, permissions, and deliverables.
- Loud saturated default accents, raw `#000000` or `#ffffff` contrast shocks, or decorative colored side-stripes.
- Walls of identical gray cards wrapping every setting row, message, or list item.
- Fake glassmorphism or blur claims where the native renderer provides opaque scrims and crisp hairlines.
- Bouncy, overshooting, or choreographed page-load animations that delay task entry.
- Browser or CSS-only layout assumptions that ignore native GPUI flex budgets and Windows UIA contracts.

## Design Principles

- Put the active task, composer, and next decision ahead of chrome.
- Keep component geometry, spacing, and typography uniform across every modal, drawer, and workspace page.
- Separate layers through warm-ink tonal contrast and disciplined three-tier strokes rather than nested cards.
- Reserve solid monochrome fill inversion (`ink()` / `on_ink()`) for primary commitment, use unfilled outlined controls (`Secondary` / `Danger`) for secondary and destructive actions, keep routine selection, focus rings, and live status calm neutral, and honor explicit user accent swatches.
- Keep motion short, interruptible, directional, and subordinate to reduced-motion preferences.

## Accessibility & Inclusion

- Preserve readable text (`>= 4.5:1`) and focus/border contrast (`>= 3.0:1`) across both Light and Dark themes and user font-size preferences (`12-16px`).
- Never communicate running, success, warning, error, or selection state by color alone.
- Maintain full keyboard navigation, deterministic modal focus capture and restoration, and Windows UIA `InvokePattern` and `ScrollPattern` compatibility.
- Respect `MotionPolicy::Reduced` across every reveal, collapse, spring, and icon transform.
