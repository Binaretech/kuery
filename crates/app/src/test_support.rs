//! Helpers shared by the UI tests.

use gpui_kit::{App, Task};

/// Runs `open`, which starts opening a window, and waits for the window:
/// GPUI opens windows on the next turn of the event loop, so the task only
/// finishes once the test context runs it.
pub fn open_test_window<T: 'static, E: std::fmt::Debug + 'static>(
    cx: &mut gpui::TestAppContext,
    open: impl FnOnce(&mut App) -> Task<Result<T, E>>,
) -> T {
    let task = cx.update(open);
    cx.run_until_parked();
    futures::FutureExt::now_or_never(task)
        .expect("the window opened")
        .expect("the window opened without an error")
}
