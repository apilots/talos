use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::QueuedMessage,
        talos_types::QueuedMessageSource,
        talos_types::MessageQueue,
        talos_types::MessageQueueAddRequest,
        talos_types::MessageQueueListRequest,
        talos_types::MessageQueueUpdateRequest,
        talos_types::MessageQueueDeleteRequest,
        talos_types::MessageQueueReorderRequest,
        talos_types::MessageQueueStartRequest,
        talos_types::MessageQueueChangedNotification,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("message-queue", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "AgentUserInput")
}
