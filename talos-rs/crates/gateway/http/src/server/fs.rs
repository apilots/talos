gateway_http_handlers! {
    product_query pub(super) read_directory_handler => read_fs_directory;
    product_json pub(super) create_directory_handler => create_fs_directory;
    json pub(super) manage_git_worktree_handler => manage_git_worktree;
    json pub(super) read_git_checkout_handler => read_git_checkout;
}
