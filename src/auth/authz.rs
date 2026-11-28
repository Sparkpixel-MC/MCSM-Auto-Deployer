use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuthzError {
    #[error("无法读取 authuser.json: {0}")]
    Io(#[from] std::io::Error),
    #[error("authuser.json 格式无效: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Viewer,
    Operator,
    Admin,
}

impl Role {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "viewer" => Some(Self::Viewer),
            "operator" => Some(Self::Operator),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    pub fn can_write(self) -> bool {
        matches!(self, Self::Operator | Self::Admin)
    }
}

pub fn authuser_path(config_path: &Path) -> PathBuf {
    let directory = config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    directory.join("authuser.json")
}

pub async fn role_for(config_path: &Path, subject: &str) -> Result<Option<Role>, AuthzError> {
    let path = authuser_path(config_path);
    let text = match tokio::fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(AuthzError::Io(error)),
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| AuthzError::Invalid(format!("JSON 解析失败: {error}")))?;
    Ok(parse_allowed(&value)?.get(subject).copied())
}

pub async fn is_allowed(config_path: &Path, subject: &str) -> Result<bool, AuthzError> {
    Ok(role_for(config_path, subject).await?.is_some())
}

fn parse_allowed(value: &Value) -> Result<HashMap<String, Role>, AuthzError> {
    let entries = match value {
        Value::Array(items) => items.as_slice(),
        Value::Object(map) => map
            .get("users")
            .and_then(Value::as_array)
            .ok_or_else(|| AuthzError::Invalid("对象格式必须包含 users 数组".to_string()))?
            .as_slice(),
        _ => {
            return Err(AuthzError::Invalid(
                "顶层必须是字符串数组或包含 users 数组的对象".to_string(),
            ))
        }
    };
    let mut allowed = HashMap::new();
    for entry in entries {
        let (sub, role) = match entry {
            Value::String(sub) => (sub.trim(), Role::Admin),
            Value::Object(map) => {
                let sub = map
                    .get("sub")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .ok_or_else(|| {
                        AuthzError::Invalid("users 对象项必须包含字符串 sub".to_string())
                    })?;
                let role = map
                    .get("role")
                    .and_then(Value::as_str)
                    .map(|value| {
                        Role::parse(value)
                            .ok_or_else(|| AuthzError::Invalid(format!("未知角色: {value}")))
                    })
                    .transpose()?
                    .unwrap_or(Role::Admin);
                (sub, role)
            }
            _ => {
                return Err(AuthzError::Invalid(
                    "users 项必须是 sub 字符串或包含 sub 的对象".to_string(),
                ))
            }
        };
        if !sub.is_empty() {
            allowed.insert(sub.to_string(), role);
        }
    }
    Ok(allowed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_array_and_users_object() {
        let array = serde_json::json!(["user-a", "user-b"]);
        match parse_allowed(&array) {
            Ok(allowed) => {
                assert_eq!(allowed.get("user-a"), Some(&Role::Admin));
                assert_eq!(allowed.get("user-b"), Some(&Role::Admin));
            }
            Err(error) => assert!(false, "array parse failed: {error}"),
        }
        let object = serde_json::json!({
            "users": [
                "user-a",
                { "sub": "user-c", "name": "User C", "role": "viewer" }
            ]
        });
        match parse_allowed(&object) {
            Ok(allowed) => {
                assert_eq!(allowed.get("user-a"), Some(&Role::Admin));
                assert_eq!(allowed.get("user-c"), Some(&Role::Viewer));
                assert!(!allowed.contains_key("user-b"));
            }
            Err(error) => assert!(false, "object parse failed: {error}"),
        }
    }

    #[test]
    fn rejects_unknown_shape() {
        let invalid = serde_json::json!({ "someone": "user-a" });
        assert!(parse_allowed(&invalid).is_err());
    }
}
