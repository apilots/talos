use super::*;
use crate::test_support::*;

mod backspace_input_tests;
mod chat_render_tests;
mod compaction_input_tests;
mod concurrency_tests;
mod input_stream_tests;
mod message_queue_tests;
mod model_picker_input_tests;
mod notice_tests;
mod pasted_image_tests;
mod scroll_render_tests;
mod swarm_tests;

mod automation_tests;

async fn press(app: &mut TuiApp, key: KeyCode) -> bool {
    press_with(app, key, KeyModifiers::NONE).await
}

async fn press_with(app: &mut TuiApp, key: KeyCode, modifiers: KeyModifiers) -> bool {
    app.handle_input(KeyEvent::new(key, modifiers))
        .await
        .unwrap()
}
