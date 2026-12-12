//! Typed environment RPC expansion and boxed protobuf carrier handling.

macro_rules! result_value {
    (boxed, $value:expr) => {
        *$value
    };
    (unboxed, $value:expr) => {
        $value
    };
}
macro_rules! invoke {
    ($client:expr, $method:ident, $request:expr, $result:ident, $variant:ident, $decode:ident, $boxed:ident) => {
        invoke!(
            $client,
            $method,
            $request,
            $result,
            $variant,
            (wire::$decode),
            $boxed
        )
    };
    ($client:expr, $method:ident, $request:expr, $result:ident, $variant:ident, $decode:expr, $boxed:ident) => {{
        if $client.is_closed() {
            return Err(crate::connection_writer::closed());
        }
        let response = $client
            .transport
            .$method(Request::new($request))
            .await
            .map_err(crate::decode_rpc_status)?
            .into_inner();
        match response.result.ok_or_else(wire::invalid)? {
            pb::$result::Result::$variant(value) => ($decode)(result_value!($boxed, value)),
            pb::$result::Result::Failure(failure) => {
                Err(error_pb::decode_failure(result_value!($boxed, failure))?)
            }
        }
    }};
}
macro_rules! environment_method {
    ($method:ident, $params_ty:ty, $resp_ty:ty, $request:ident, $response:ident, $result:ident, $variant:ident, $enc_params:expr, $dec_params:expr, $enc_result:expr, $dec_result:expr, $boxed:ident, ($reserve:expr)) => {
        fn $method(
            &self,
            context: WorkerEnvironmentContext,
            params: $params_ty,
        ) -> AgentFuture<'_, TalosResult<$resp_ty>> {
            Box::pin(async move {
                invoke!(
                    self,
                    $method,
                    pb::$request {
                        auth: Some(node_pb::encode_auth(self.auth.clone())),
                        context: Some(context),
                        params: Some(($enc_params)(params)?),
                    },
                    $result,
                    $variant,
                    $dec_result,
                    $boxed
                )
            })
        }
    };
}
macro_rules! submit_methods {
    (() $(($group:ident, $cmd:ident, $cmd_mod:ident, $reply:ident, $reply_mod:ident) [
        $(($method:ident, $params:ty, $result:ty, $command:ident, $response:ident, $enc:expr, $dec:expr, $er:expr, $dr:expr, $boxed:ident, $command_box:ident))*
    ])*) => { $($(
        fn $method(&self, context: WorkerEnvironmentContext, params: $params) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async move {
                let payload = pb::talos_request::Payload::$group(pb::$cmd {
                    command: Some(pb::$cmd_mod::Command::$command(($enc)(params)?.into())),
                });
                let pb::talos_response::Result::$group(reply) = self.submit_talos(context, payload).await? else {
                    return Err(wire::invalid());
                };
                match reply.reply {
                    Some(pb::$reply_mod::Reply::$response(value)) => ($dr)(result_value!($boxed, value)),
                    _ => Err(wire::invalid()),
                }
            })
        }
    )*)* };
}
