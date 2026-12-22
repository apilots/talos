//! Single DNS label codec for scoped personal preview origins (`r-<base36>-<base36>`).
use talos_error::{ErrorCode, TalosError, TalosResult};

/// Single DNS label encoding `(computer_id, preview_id)` as `r-<base36>-<base36>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewSubdomainRoute {
    computer_id: uuid::Uuid,
    preview_id: uuid::Uuid,
}

impl PreviewSubdomainRoute {
    pub fn new(computer_id: &str, preview_id: &str) -> TalosResult<Self> {
        Ok(Self {
            computer_id: uuid::Uuid::parse_str(computer_id).map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Personal preview Computer identity is invalid.",
                    error,
                )
            })?,
            preview_id: uuid::Uuid::parse_str(preview_id).map_err(|error| {
                TalosError::from_source(
                    ErrorCode::InvalidRequest,
                    "Personal preview capability is invalid.",
                    error,
                )
            })?,
        })
    }

    pub fn host_label(&self) -> String {
        format!(
            "r-{}-{}",
            base36(self.computer_id.as_u128()),
            base36(self.preview_id.as_u128())
        )
    }

    pub fn from_host_label(label: &str) -> TalosResult<Option<Self>> {
        let Some(rest) = label.strip_prefix("r-") else {
            return Ok(None);
        };
        let invalid = || {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Personal preview routing identity is invalid.",
            )
        };
        let (computer, preview) = rest.split_once('-').ok_or_else(invalid)?;
        let decode = |value: &str| {
            if value.is_empty()
                || value.len() > 25
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            {
                return Err(invalid());
            }
            u128::from_str_radix(value, 36)
                .map(uuid::Uuid::from_u128)
                .map_err(|_| invalid())
        };
        Ok(Some(Self {
            computer_id: decode(computer)?,
            preview_id: decode(preview)?,
        }))
    }

    pub fn computer_id(&self) -> String {
        self.computer_id.to_string()
    }

    pub fn preview_id(&self) -> String {
        self.preview_id.to_string()
    }
}

fn base36(mut value: u128) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut buffer = [b'0'; 25];
    let mut index = 25;
    loop {
        index -= 1;
        buffer[index] = DIGITS[(value % 36) as usize];
        value /= 36;
        if value == 0 {
            break;
        }
    }
    buffer[index..]
        .iter()
        .map(|byte| char::from(*byte))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_subdomain_route_round_trips_within_one_wildcard_dns_label() {
        let computer = uuid::Uuid::from_u128(u128::MAX).to_string();
        let preview = uuid::Uuid::new_v4().to_string();
        let route = PreviewSubdomainRoute::new(&computer, &preview).unwrap();
        let label = route.host_label();
        assert!(label.len() <= 63);
        let decoded = PreviewSubdomainRoute::from_host_label(&label)
            .unwrap()
            .unwrap();
        assert_eq!(
            (decoded.computer_id(), decoded.preview_id()),
            (computer, preview)
        );
        assert!(PreviewSubdomainRoute::from_host_label("r-zzzzzzzzzzzzzzzzzzzzzzzzz-1").is_err());
        assert!(PreviewSubdomainRoute::from_host_label("r-1-1-extra").is_err());
        assert!(PreviewSubdomainRoute::from_host_label("r--1").is_err());
        assert!(PreviewSubdomainRoute::from_host_label("local-preview")
            .unwrap()
            .is_none());
    }
}
