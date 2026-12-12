gateway_http_handlers! {
    product_query_first pub(super) list_projects_handler => list_projects;
    path pub(super) get_project_handler => get_project [project_id];
    product_json pub(super) create_project_handler => create_project;
    path_json pub(super) patch_project_handler => patch_project [project_id];
    path pub(super) delete_project_handler => delete_project [project_id];
}
