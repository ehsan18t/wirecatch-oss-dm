//! The order of downloads in a queue's line, and of the queues: where Alt+Up and Alt+Down move
//! the selection, and where dragged rows and queues land.

use std::collections::HashSet;
use std::hash::Hash;

use wirecatch_protocol::DownloadId;

use crate::backend::{Backend, said};

/// Puts queue `queue`'s line in `order`: the manager first, then the list, which no event tells.
pub fn apply(
    library: &gpui_kit::Entity<crate::library::Library>,
    queue: wirecatch_protocol::QueueId,
    order: Vec<DownloadId>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    use gpui_kit::component::WindowExt as _;

    let sent = order.clone();
    let done = Backend::run(cx, move |manager| async move {
        wirecatch_shell::api::reorder(&manager, queue, &sent)
    });
    let library = library.clone();
    window
        .spawn(cx, async move |cx| {
            let Some(answered) = said(done.await) else {
                return;
            };
            let refused = answered.err();
            crate::closing::may_have_closed(cx.update(|window, cx| match refused {
                None => library.update(cx, |library, cx| {
                    library.reorder(&order);
                    cx.notify();
                }),
                Some(message) => window.push_notification(message, cx),
            }));
        })
        .detach();
}

/// Split in line order, not selection order. A single row or queue needs no set.
fn split<T: Copy + Eq + Hash>(line: &[T], chosen: &[T]) -> (Vec<T>, Vec<T>) {
    let rows = line.iter().copied();
    if let [only] = chosen {
        return rows.partition(|id| id == only);
    }
    let chosen: HashSet<_> = chosen.iter().copied().collect();
    rows.partition(|id| chosen.contains(id))
}

/// `line` with the `chosen` downloads moved one place up (`up`) or down, keeping their own order;
/// `None` when they are already at that end or none of the line is chosen.
pub fn nudged(line: &[DownloadId], chosen: &[DownloadId], up: bool) -> Option<Vec<DownloadId>> {
    if chosen.is_empty() {
        return None;
    }
    let (moving, mut next) = split(line, chosen);
    let at = if up {
        // Nothing before the first chosen row was removed.
        let first = moving.first()?;
        line.iter().position(|id| id == first)?.checked_sub(1)?
    } else {
        let last = moving.last()?;
        let below = line.get(line.iter().rposition(|id| id == last)? + 1)?;
        next.iter().position(|id| id == below)? + 1
    };
    next.splice(at..at, moving);
    (next != line).then_some(next)
}

/// `line` with the `moving` items dropped on `target`, keeping their own order: before it when
/// they came from below, after it when they came from above, so a drop always lands where the
/// pointer let go. `None` (or a target not in the line) puts them at the end; `None` is also the
/// answer when the order would not change.
pub fn placed<T: Copy + Eq + Hash>(line: &[T], moving: &[T], target: Option<T>) -> Option<Vec<T>> {
    if target.is_some_and(|target| moving.contains(&target)) {
        return None;
    }
    let (moved, mut next) = split(line, moving);
    let first = moved.first()?;
    let at = target
        .and_then(|target| {
            let rest = next.iter().position(|id| *id == target)?;
            let start = line.iter().position(|id| id == first)?;
            // Only targets above the first moved row still precede that position.
            Some(if rest < start { rest } else { rest + 1 })
        })
        .unwrap_or(next.len());
    next.splice(at..at, moved);
    (next != line).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[i64]) -> Vec<DownloadId> {
        list.iter().copied().map(DownloadId).collect()
    }

    #[test]
    fn the_chosen_move_one_place_together() {
        let line = ids(&[1, 2, 3, 4, 5]);
        assert_eq!(nudged(&line, &ids(&[3]), true), Some(ids(&[1, 3, 2, 4, 5])));
        assert_eq!(
            nudged(&line, &ids(&[3]), false),
            Some(ids(&[1, 2, 4, 3, 5]))
        );
        assert_eq!(
            nudged(&line, &ids(&[2, 4]), true),
            Some(ids(&[2, 4, 1, 3, 5]))
        );
        assert_eq!(
            nudged(&line, &ids(&[2, 4]), false),
            Some(ids(&[1, 3, 5, 2, 4]))
        );
    }

    #[test]
    fn nothing_moves_past_an_end_or_without_a_choice() {
        let line = ids(&[1, 2, 3]);
        assert_eq!(nudged(&line, &ids(&[1]), true), None);
        assert_eq!(nudged(&line, &ids(&[3]), false), None);
        assert_eq!(nudged(&line, &ids(&[9]), true), None);
    }

    #[test]
    fn a_drop_between_selected_rows_keeps_their_line_order() {
        let line = ids(&[1, 2, 3, 4, 5]);
        let moving = ids(&[4, 2]);
        assert_eq!(
            placed(&line, &moving, Some(DownloadId(3))),
            Some(ids(&[1, 3, 2, 4, 5]))
        );
        assert_eq!(placed(&line, &moving, None), Some(ids(&[1, 3, 5, 2, 4])));
    }

    #[test]
    fn dropped_items_land_where_they_were_dropped_in_their_own_order() {
        let line = ids(&[1, 2, 3, 4, 5]);
        assert_eq!(
            placed(&line, &ids(&[4, 2]), Some(DownloadId(1))),
            Some(ids(&[2, 4, 1, 3, 5])),
            "dragged up: before the row dropped on"
        );
        assert_eq!(
            placed(&line, &ids(&[2]), Some(DownloadId(3))),
            Some(ids(&[1, 3, 2, 4, 5])),
            "dragged down: after the row dropped on"
        );
        assert_eq!(
            placed(&line, &ids(&[1]), Some(DownloadId(5))),
            Some(ids(&[2, 3, 4, 5, 1])),
            "dragged down to the last row: to the end"
        );
        assert_eq!(placed(&line, &ids(&[1]), None), Some(ids(&[2, 3, 4, 5, 1])));
        assert_eq!(placed(&line, &ids(&[3]), Some(DownloadId(3))), None);
        assert_eq!(placed(&line, &ids(&[9]), None), None);
    }
}
