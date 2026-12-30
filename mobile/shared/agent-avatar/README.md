# Agent avatar resources

Both native apps use the **same** bundle. The checked-in WebP files are source
artwork for offline mobile use. Neither client needs a JavaScript runtime, a
browser, or the Web project at build time. The Swift package copies the assets
directory and Android uses it as an assets source directory.

## Refresh from the Web client

From the repository root with the web workspace dependencies installed, run

```sh
node mobile/shared/agent-avatar/tools/generate.mjs
python3 mobile/shared/agent-avatar/tools/check.py
```

Set CHROME_BIN to a Chromium executable if necessary. The generator reads
talos-app/web/src/features/agents, renders the Web textures and character
expressions offscreen, and samples Web poses. Keep the app SDK enums in
sync with the Gateway contract. Check source art and animation changes in
both clients after regeneration. Browser rasterizers can differ slightly.

## Native playback

Each sheet has four columns and three rows. A shape-material sheet is indexed
by color. A character sheet is indexed by the expression in the current pose.
The native renderers work on a 100-unit canvas at 15 samples per second.
Pose rows contain x, y, radians, horizontal and vertical scale, character cell,
glint intensity, then two quadratic eye strokes. Each stroke has a width, a
start point, a control point and an end point, relative to the center.

Each live track has 36 entrance frames and 90 looping frames. Never replay the
entrance on a routine snapshot refresh. Idle lift is sampled at Web's small
shape amplitude (10 units). Small characters use 1.5 times that lift.

Tap reactions use a separate clock. Read `durations[action]` in seconds and
sample the 30-frame `gesture-<action>` track for idle taps and editor gestures.
Other interactive states use `reaction-<state>` to preserve their expressions
(thinking glances toward the viewer, failed shakes, the rest nod). Return to
the ongoing activity when the reaction expires. Completed, paused and offline
avatars ignore taps. Reduced motion and historical rows can draw one frame. An uploaded
image keeps its original pixels. Its activity appears as a separate status dot.

The catalog favors small-screen expression contrast. Character faces use the
nearest sampled expression and do not reproduce continuous pupil or hair motion.
Material textures are baked once, so a moving specular highlight is omitted.
A scaled pose preserves the overall body motion. The active session, its
handoffs, and confirmed results determine which track is shown. No task state
is persisted with the avatar.
