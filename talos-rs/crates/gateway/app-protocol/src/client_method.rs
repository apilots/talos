use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use ts_rs::TS;

use crate::errors::AppServerErrorBody;

macro_rules! define_client_methods {
    ($(
        (
            $variant:ident,
            $wire:literal,
            $fn:ident,
            $req:ty,
            $resp:ty,
            [ $(#[$attr:meta])* ],
            $param_def:ident,
            $transfer:ident,
            $target:ident
        );
    )*) => {
        #[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
        pub enum ClientMethod {
            $(
                #[serde(rename = $wire)]
                $variant,
            )*
        }

        impl ClientMethod {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }
        }

        impl fmt::Display for ClientMethod {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for ClientMethod {
            type Err = AppServerErrorBody;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                match value {
                    $($wire => Ok(Self::$variant),)*
                    _ => Err(AppServerErrorBody::method_not_found(value)),
                }
            }
        }
    };
}

gateway_api_manifest!(define_client_methods);
