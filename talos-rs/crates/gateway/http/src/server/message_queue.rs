gateway_http_handlers! {
    json pub(super) add_queued_message_handler => add_queued_message;
    path pub(super) list_session_queue_handler => list_message_queue [session_id];
    json pub(super) list_message_queue_handler => list_message_queue;
    json pub(super) update_queued_message_handler => update_queued_message;
    json pub(super) delete_queued_message_handler => delete_queued_message;
    json pub(super) reorder_message_queue_handler => reorder_message_queue;
    json pub(super) start_queued_message_handler => start_queued_message;
}
