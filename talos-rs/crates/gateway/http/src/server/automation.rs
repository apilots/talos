//! Public automation operations use the original authenticated Gateway.

gateway_http_handlers! {
    json pub(super) session_automation_handler => session_automation;
    json pub(super) execute_automation_handler => execute_automation;
    json pub(super) list_automation_handler => list_automation;
    json pub(super) automation_command_catalog_handler => automation_command_catalog;
    json pub(super) resolve_automation_command_handler => resolve_automation_command;
    product_json pub(super) list_builtin_jobs_handler => list_builtin_jobs;
    product_json pub(super) control_builtin_job_handler => control_builtin_job;
}
