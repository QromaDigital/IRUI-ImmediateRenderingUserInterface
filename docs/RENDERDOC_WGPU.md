# Capturing IRUI wgpu Frames in RenderDoc (List 4 #104)

1. Build your example or app with debug symbols off/minimal if desired:
   ```sh
   cargo build --example gallery
   ```
2. Launch RenderDoc (`qrenderdoc`) and select your compiled binary under
   **Launch Application**.
3. On Linux, force Vulkan so RenderDoc can hook the swapchain cleanly:
   ```sh
   WGPU_BACKEND=vulkan
   ```
   On Windows, `WGPU_BACKEND=dx12` or `WGPU_BACKEND=vulkan` both work.
4. Trigger a UI change (remember IRUI emits **0 frames while idle**), then
   press **F12** or **Print Screen** to capture the active frame.
5. In the Event Browser, inspect:
   - `irui-pass` (main instanced SDF/text/image pass)
   - `irui-damage-pass` (when using `draw_offscreen_damage`)
   - Scissor rects, glyph mask atlas (`irui-glyph-mask`), and instance buffer
     uploads (`irui-verts`).
