//! Bounded ordered input queue with motion coalescing and priority releases.

use std::collections::VecDeque;
use x11_bridge_protocol::messages::Input;

/// Default soft capacity for ordered non-release input events.
pub const DEFAULT_QUEUE_CAPACITY: usize = 512;

/// Ordered bridge input queue.
///
/// Consecutive pointer motion is coalesced into the most recent position or
/// held in a single pending slot when the queue is at capacity. Key, button
/// and wheel batches are never dropped by coalescing. Host input that exceeds
/// capacity is rejected atomically; synthetic release batches can bypass the
/// soft capacity so held input is always released in order.
#[derive(Clone, Debug)]
pub struct InputQueue {
    capacity: usize,
    events: VecDeque<Input>,
    pending_motion: Option<(u32, u32)>,
    overflowed: bool,
}

impl InputQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            events: VecDeque::new(),
            pending_motion: None,
            overflowed: false,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of ordered events currently queued, excluding a pending motion.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.pending_motion.is_none()
    }

    pub fn is_overflowed(&self) -> bool {
        self.overflowed
    }

    pub fn mark_overflowed(&mut self) {
        self.overflowed = true;
    }

    /// Queues pointer motion. Consecutive motion replaces the queued tail; if
    /// the queue is full the latest position waits in one pending slot until
    /// drain or until a non-motion batch needs the slot.
    pub fn push_motion(&mut self, x: u32, y: u32) {
        if let Some(Input::Motion {
            x: tail_x,
            y: tail_y,
        }) = self.events.back_mut()
        {
            *tail_x = x;
            *tail_y = y;
            self.pending_motion = None;
        } else if self.events.len() < self.capacity {
            self.events.push_back(Input::Motion { x, y });
        } else {
            self.pending_motion = Some((x, y));
        }
    }

    /// Appends a non-motion ordered batch atomically. Returns `false` without
    /// modifying the queue when the soft capacity would be exceeded.
    pub fn push_batch(&mut self, batch: &[Input]) -> bool {
        if batch.is_empty() {
            return true;
        }
        let motion_slot = usize::from(
            self.pending_motion.is_some()
                && !matches!(self.events.back(), Some(Input::Motion { .. })),
        );
        if self
            .events
            .len()
            .saturating_add(motion_slot)
            .saturating_add(batch.len())
            > self.capacity
        {
            return false;
        }
        if let Some((x, y)) = self.pending_motion.take() {
            if let Some(Input::Motion {
                x: tail_x,
                y: tail_y,
            }) = self.events.back_mut()
            {
                *tail_x = x;
                *tail_y = y;
            } else {
                self.events.push_back(Input::Motion { x, y });
            }
        }
        for event in batch {
            self.events.push_back(event.clone());
        }
        true
    }

    /// Appends a synthetic release/escape event even when the queue is at or
    /// over capacity. Ordering is preserved after already queued host input.
    pub fn push_priority(&mut self, event: Input) {
        self.events.push_back(event);
    }

    pub fn clear_pending_motion(&mut self) {
        self.pending_motion = None;
    }

    /// Moves all queued events into `out`, appending a pending coalesced
    /// motion at the tail and clearing the overflow latch.
    pub fn drain_into(&mut self, out: &mut Vec<Input>) {
        out.extend(self.events.drain(..));
        if let Some((x, y)) = self.pending_motion.take() {
            out.push(Input::Motion { x, y });
        }
        self.overflowed = false;
    }

    pub fn drain(&mut self) -> Vec<Input> {
        let mut events = Vec::with_capacity(self.events.len() + 1);
        self.drain_into(&mut events);
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(keysym: u32, pressed: bool) -> Input {
        Input::Key { keysym, pressed }
    }

    fn button(button: u8, pressed: bool) -> Input {
        Input::Button { button, pressed }
    }

    #[test]
    fn consecutive_motion_coalesces_without_reordering_batches() {
        let mut queue = InputQueue::new(16);
        queue.push_motion(1, 2);
        queue.push_motion(3, 4);
        queue.push_motion(5, 6);
        assert!(queue.push_batch(&[button(1, true)]));
        queue.push_motion(7, 8);
        queue.push_motion(9, 10);
        assert!(queue.push_batch(&[button(1, false)]));
        queue.push_motion(11, 12);
        assert_eq!(
            queue.drain(),
            vec![
                Input::Motion { x: 5, y: 6 },
                button(1, true),
                Input::Motion { x: 9, y: 10 },
                button(1, false),
                Input::Motion { x: 11, y: 12 },
            ]
        );
    }

    #[test]
    fn full_queue_rejects_batches_atomically_and_keeps_latest_motion_pending() {
        let mut queue = InputQueue::new(3);
        assert!(queue.push_batch(&[key(1, true), key(2, true), key(3, true)]));
        assert!(!queue.push_batch(&[key(4, true)]));
        assert_eq!(queue.len(), 3);
        queue.push_motion(10, 20);
        queue.push_motion(30, 40);
        assert!(!queue.push_batch(&[button(2, true), button(2, false)]));
        assert_eq!(queue.len(), 3);
        assert_eq!(
            queue.drain(),
            vec![
                key(1, true),
                key(2, true),
                key(3, true),
                Input::Motion { x: 30, y: 40 },
            ]
        );
        assert!(queue.is_empty());
    }

    #[test]
    fn pending_motion_flushes_at_tail_then_precedes_next_batch() {
        let mut queue = InputQueue::new(3);
        assert!(queue.push_batch(&[key(1, true), key(2, true), key(3, true)]));
        queue.push_motion(7, 8);
        assert_eq!(
            queue.drain(),
            vec![
                key(1, true),
                key(2, true),
                key(3, true),
                Input::Motion { x: 7, y: 8 }
            ]
        );
        queue.push_motion(9, 10);
        assert!(queue.push_batch(&[key(1, false), key(2, false)]));
        assert_eq!(
            queue.drain(),
            vec![Input::Motion { x: 9, y: 10 }, key(1, false), key(2, false),]
        );
    }

    #[test]
    fn priority_releases_bypass_capacity_in_order() {
        let mut queue = InputQueue::new(1);
        assert!(queue.push_batch(&[key(97, true)]));
        queue.push_priority(key(97, false));
        queue.push_priority(Input::ReleaseAll);
        assert_eq!(
            queue.drain(),
            vec![key(97, true), key(97, false), Input::ReleaseAll]
        );
    }

    #[test]
    fn overflow_latch_clears_on_drain() {
        let mut queue = InputQueue::new(1);
        assert!(!queue.is_overflowed());
        queue.mark_overflowed();
        assert!(queue.is_overflowed());
        let _ = queue.drain();
        assert!(!queue.is_overflowed());
    }
}
