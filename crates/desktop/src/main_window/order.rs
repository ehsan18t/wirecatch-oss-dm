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
