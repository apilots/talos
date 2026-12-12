//! Typed environment RPC expansion and boxed protobuf carrier handling.

macro_rules! result_value {
    (boxed, $value:expr) => {
        *$value
    };
    (unboxed, $value:expr) => {
        $value
    };
}
macro_rules! submit_methods {
    (@argument $name:ident, $ty:ty) => { $name };
    (@argument $name:ident,) => { () };
    (() $(($group:ident, $cmd:ident, $cmd_mod:ident, $reply:ident, $reply_mod:ident) [
        $(($method:ident, $($params:ty)?, $result:ty, $command:ident, $response:ident,
           $enc:expr, $dec:expr, $er:expr, $dr:expr, $boxed:ident, $command_box:ident, ($reserve:expr)))*
    ])*) => { $($(
        fn $method(
            &self,
            context: WorkerEnvironmentContext,
            $(params: $params,)?
        ) -> AgentFuture<'_, TalosResult<$result>> {
            Box::pin(async move {
                let command = ($enc)(submit_methods!(@argument params, $($params)?))?;
                let payload = pb::talos_request::Payload::$group(pb::$cmd {
                    command: Some(pb::$cmd_mod::Command::$command(command.into())),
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
