gateway_rpc_routes! {
    post product_query_first refresh_skills;
    get product_query suggest_skills;
    post product_json read_skill;
    post product_json resolve_skills;
}

gateway_http_handlers! {
    product_query pub(super) list_skills_handler => list_skills;
}
