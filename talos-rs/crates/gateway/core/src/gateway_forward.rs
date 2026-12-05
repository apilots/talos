//! Typed forwarding for the current personal Agent management methods.
macro_rules! gateway_implementation {
    ($($method:ident($request:ty) -> $response:ty;)* ; $($other:tt)*) => {
        #[async_trait::async_trait]
        impl crate::Gateway for crate::ServiceGateway {
            $(async fn $method(&self, actor: &talos_service::Actor, request: $request) -> talos_error::TalosResult<$response> {
                self.service.$method(actor, request).await
            })*
            $($other)*
        }
    };
}
