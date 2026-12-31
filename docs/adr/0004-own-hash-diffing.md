# ADR 0004 — Own-hash diffing vs subtree-hash layout caching

Status: accepted (M0, bug-fixed in M0 follow-up)

## Context

Two different questions need two different hashes:

- *Layout*: "can I reuse this subtree's measured size?" — depends on the
  whole subtree, so the key must be a subtree hash.
- *Damage*: "which screen rects must repaint?" — a changed leaf should
  damage its own rect (plus any rect that actually moved), not every
  ancestor.

The first implementation diffed by subtree hash: changing one label made
every ancestor's hash change, and since ancestors span the window, every
text edit damaged the full screen (caught by
`small_change_produces_small_damage`).

## Decision

- Each node carries `own_hash` (own fields only: kind, text, style, value,
  checked, custom damage key) and `hash` (subtree aggregate).
- The layout cache keys on the **subtree** hash so unchanged subtrees can
  reuse their measured sizes.
- Frame skipping compares the root **subtree** hash.
- Diffing compares per-node **own** hash *and* rect: a node is damaged
  when its own hash changed or its laid-out rect moved/resized; damage is
  old∪new rects (which covers reflowed siblings and resized ancestors
  because their rects are compared individually), plus old rects of
  removed nodes, plus `force_damage` ids.

## Consequences

- Small changes damage small regions (label line, not the window).
- Ancestor *backgrounds* need no explicit propagation: if an ancestor's
  rect changed it is damaged by its own rect comparison; if it didn't
  change, repainting only the leaf's (clipped) item rects over a clear
  is wrong only when a leaf overflows its ancestor — damage rects are
  screen-space and items are redrawn clipped to them, so ancestors'
  items intersecting the damage are repainted too.
- Containers that clip (`Style::clip`, scroll areas) put clip items in the
  scene, and repainting replays them inside each damage rect.
- Paint that can leave a node's layout rect (shadows, shaped glyph ink) is
  tracked on top of the rect comparison.
- Hover highlight is chosen at paint time, so its damage comes from the same
  layout as the paint.
- `tests/clip_damage.rs` and `tests/damage_oracle.rs` check that partial
  repaints give the same pixels as full ones.

## Alternatives considered

- Subtree-hash diffing (rejected: full-screen damage per keystroke).
- Dirty flags from the view (rejected: view is immediate-mode; it does
  not know what changed — diffing from retained state is the only
  sound source).
