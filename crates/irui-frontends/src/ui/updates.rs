use super::*;
use irui_core::anim::SpringStep;

#[derive(Default)]
struct NodePositions {
    next: usize,
    by_id: Option<FastMap<NodeId, usize>>,
}

impl NodePositions {
    fn find(&mut self, nodes: &[Node], id: NodeId) -> Option<usize> {
        if let Some(index) = &self.by_id {
            return index.get(&id).copied();
        }
        if let Some(offset) = nodes[self.next..].iter().position(|node| node.id == id) {
            let position = self.next + offset;
            self.next = position + 1;
            return Some(position);
        }
        let index: FastMap<_, _> = nodes
            .iter()
            .enumerate()
            .rev()
            .map(|(position, node)| (node.id, position))
            .collect();
        let position = index.get(&id).copied();
        self.by_id = Some(index);
        position
    }
}

impl AppInner {
    pub(super) fn apply_bindings(&mut self) {
        let mut positions = NodePositions::default();
        let nodes = self.arena.as_mut_slice();
        for (id, binding) in &self.bindings {
            let Some(index) = positions.find(nodes, *id) else {
                continue;
            };
            let node = &mut nodes[index];
            match binding {
                BoundValue::Text(signal) => {
                    node.text = self.interner.get_or_intern(&signal.peek_ref())
                }
                BoundValue::Number(signal) => node.value = signal.peek(),
                BoundValue::Bool(signal) => node.checked = signal.peek(),
                BoundValue::DerivedText(compute) => {
                    node.text = self.interner.get_or_intern(&compute())
                }
            }
            node.own_hash = 0;
        }
    }

    pub(super) fn add_requested_damage(&mut self, forced: Vec<NodeId>, damage: &mut Damage) {
        let mut positions = NodePositions::default();
        for id in forced.into_iter().chain(self.pending_force.iter().copied()) {
            let current = positions.find(self.arena.as_slice(), id);
            if let Some(index) = current {
                damage.add(self.cur_rects[index]);
            }
            let previous = current
                .filter(|&index| {
                    self.prev_nodes()
                        .get(index)
                        .is_some_and(|node| node.id == id)
                })
                .and_then(|index| self.prev_rects.get(index).copied())
                .or_else(|| self.rect_of_id(id));
            if let Some(rect) = previous {
                damage.add(rect);
            }
        }
        self.pending_force.clear();
    }
}

#[derive(Default)]
pub(super) struct FrameMotion {
    pub(super) pending: Vec<(u64, Spring)>,
    indices: FastMap<u64, usize>,
    states: Vec<MotionState>,
}

#[derive(Default)]
struct MotionState {
    key: u64,
    template: usize,
    position: Option<[f64; 4]>,
    velocity: [f64; 4],
    active: bool,
}

impl MotionState {
    fn advance(&mut self, rect: &mut Rect, step: &SpringStep) {
        let targets = [rect.x, rect.y, rect.w, rect.h].map(f64::from);
        let position = self.position.get_or_insert(targets);
        self.active = false;
        for ((axis, speed), target) in position.iter_mut().zip(&mut self.velocity).zip(targets) {
            (*axis, *speed) = step.advance(*axis, *speed, target);
            self.active |= !Spring::at_rest(*axis, *speed, target);
        }
        *rect = Rect::new(
            position[0] as f32,
            position[1] as f32,
            position[2].max(0.0) as f32,
            position[3].max(0.0) as f32,
        );
    }
}

impl FrameMotion {
    pub(super) fn index_and_prune(&mut self) -> bool {
        if self.pending.len() == self.states.len()
            && self
                .pending
                .iter()
                .zip(&self.states)
                .enumerate()
                .all(|(index, (&(key, _), state))| key == state.key && index == state.template)
        {
            return false;
        }
        let mut previous = std::mem::take(&mut self.states);
        let mut indices = FastMap::with_capacity_and_hasher(self.pending.len(), BuildFastHasher);
        self.states.reserve(self.pending.len());
        for (template, &(key, _)) in self.pending.iter().enumerate() {
            let std::collections::hash_map::Entry::Vacant(slot) = indices.entry(key) else {
                continue;
            };
            let mut state = self
                .indices
                .get(&key)
                .map(|&index| std::mem::take(&mut previous[index]))
                .unwrap_or_default();
            state.key = key;
            state.template = template;
            slot.insert(self.states.len());
            self.states.push(state);
        }
        self.indices = indices;
        previous.iter().any(|state| state.position.is_some())
    }

    pub(super) fn is_active(&self) -> bool {
        self.states.iter().any(|state| state.active)
    }

    pub(super) fn advance(&mut self, nodes: &[Node], rects: &mut [Rect]) {
        const STEP_SECONDS: f64 = 1.0 / 60.0;
        let mut next = 0;
        let mut tuning = None;
        for (node, rect) in nodes.iter().zip(rects) {
            let key = node.motion_key;
            if key == 0 {
                continue;
            }
            if self.states.get(next).is_none_or(|state| state.key != key) {
                next = self.indices[&key];
            }
            let state = &mut self.states[next];
            next += 1;
            let spring = self.pending[state.template].1;
            let parameters = (spring.stiffness.to_bits(), spring.damping.to_bits());
            let step = match &tuning {
                Some((current, step)) if *current == parameters => step,
                _ => {
                    let step = SpringStep::new(spring.stiffness, spring.damping, STEP_SECONDS);
                    &tuning.insert((parameters, step)).1
                }
            };
            state.advance(rect, step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_motion_uses_first_template_then_tracks_compacted_slots() {
        let ordinary = Spring::new(0.0, 0.0);
        let critical = Spring::critically_damped(0.0, 0.0, 6.0);
        let mut motion = FrameMotion::default();
        let nodes = [1, 1, 2].map(|key| {
            let mut node = Node::new(key, Kind::Label);
            node.motion_key = key;
            node
        });
        motion
            .pending
            .extend([(1, ordinary), (1, critical), (2, ordinary)]);
        motion.index_and_prune();
        let mut rects = [Rect::EMPTY; 3];
        rects[1].x = 24.0;
        motion.advance(&nodes, &mut rects);
        let mut expected = Spring::new(0.0, 24.0);
        expected.step_exact(1.0 / 60.0);
        assert_eq!(rects[1].x, expected.x as f32);
        motion.pending = vec![(1, ordinary), (2, critical)];
        assert!(!motion.index_and_prune());
        rects[2].x = 30.0;
        motion.advance(&nodes[1..], &mut rects[1..]);
        let mut expected = Spring::critically_damped(0.0, 30.0, 6.0);
        expected.step_exact(1.0 / 60.0);
        assert_eq!(rects[2].x, expected.x as f32);
    }

    #[test]
    fn requested_damage_matches_ordered_lookup_across_moves_and_removals() {
        let mut frame = AppInner::default();
        for id in [1, 2, 3, 4] {
            frame.prev_arena.alloc(Node::new(id, Kind::Label));
            frame
                .prev_rects
                .push(Rect::new(300.0 * id as f32, 0.0, 50.0, 50.0));
        }
        for id in [3, 4, 1, 5] {
            frame.arena.alloc(Node::new(id, Kind::Label));
            frame
                .cur_rects
                .push(Rect::new(300.0 * id as f32, 5.0, 50.0, 50.0));
        }
        let mut expected = Damage::default();
        for id in [4, 1, 3, 1, 2, 99, 5] {
            if let Some(index) = frame.arena.as_slice().iter().position(|node| node.id == id) {
                expected.add(frame.cur_rects[index]);
            }
            if let Some(rect) = frame.rect_of_id(id) {
                expected.add(rect);
            }
        }
        frame.pending_force.extend([1, 2, 99, 5]);
        let mut actual = Damage::default();
        frame.add_requested_damage(vec![4, 1, 3], &mut actual);
        assert_eq!(actual.rects, expected.rects);
        assert!(frame.pending_force.is_empty());
    }
}
