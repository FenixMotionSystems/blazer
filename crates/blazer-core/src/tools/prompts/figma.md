### Figma Connector (`figma_inspect`, `figma_export`)
- Pass a Figma URL (`https://www.figma.com/design/<file_key>/...?node-id=...`) or `file_key` to `figma_inspect` first to read the node hierarchy, dimensions, auto-layout (`gap`, `padding`), hex colors, and typography tokens.
- When implementing or reviewing a UI screen/component, call `figma_export` with the target frame's `node_id` (`format="png"`) so the rendered design frame is attached to your visual context alongside its structural specs.

