# Provider artwork

Unmodified source artwork used to identify Agent Providers in the product UI.

- Codex: the OpenAI mark served by the official Codex product site's favicon,
  https://openai.com/favicon.svg (product: https://openai.com/codex/).
- Antigravity: the official full-color icon from
  https://antigravity.google/press, asset
  https://antigravity.google/assets/image/brand/antigravity-icon__full-color.svg.
- Claude Code: the official product icon from https://claude.com/icon.svg.
- Pi: the official compact badge from https://pi.dev/press-kit,
  https://pi.dev/favicon.svg.
- Talos: the project's current default `portrait-light` preset, resolved through AppIcon
  from talos-app/shared/app-icons/portrait-light/source.jpg. The default is owned
  by talos-app/shared/app-icons/catalog.json; `classic` is a separate legacy preset
  and the Browser Workspace home mark, not the default app identity.

Provider marks are separate from user-selected Agent avatars. Original artwork
is retained; no letter substitutes, recoloring, or generated provider logos.

## Character avatars

`story-characters.webp` and `festival-characters.webp` are original illustrations
generated for the Agent Team editor. Each is a 1254 × 1254 transparent sheet.
The frame rectangles and facial anchors in `../avatar-story.ts` use source
pixels. Keep them in sync when replacing the art.
