//! Maps the CasDoor roles reported for a signed-in user onto dashboard roles.
//!
//! Who gets access is decided entirely in CasDoor by assigning roles to users;
//! the configuration only names which CasDoor roles correspond to each
//! dashboard role.

use crate::config::{Role, SsoConfig};

/// The highest dashboard role whose configured CasDoor roles intersect
/// `grants`. `None` means the user is not allowed to use the dashboard.
pub fn resolve_role(grants: &[String], sso: &SsoConfig) -> Option<Role> {
    sso.role_lists().into_iter().find_map(|(role, names)| {
        names
            .iter()
            .any(|name| has_grant(grants, name))
            .then_some(role)
    })
}

fn has_grant(grants: &[String], configured: &str) -> bool {
    grants.iter().any(|grant| same_role(grant, configured))
}

/// CasDoor identifies a role as `owner/name`. A bare name on either side
/// matches any owner; qualified names must match exactly.
fn same_role(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (a.contains('/'), b.contains('/')) {
        (false, true) => b.rsplit('/').next() == Some(a),
        (true, false) => a.rsplit('/').next() == Some(b),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SsoConfig {
        SsoConfig {
            admin_roles: vec!["org/mcsm-admin".to_string()],
            operator_roles: vec!["mcsm-operator".to_string()],
            viewer_roles: vec!["mcsm-viewer".to_string(), "mcsm-readonly".to_string()],
            ..SsoConfig::default()
        }
    }

    fn grants(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn highest_matching_role_wins() {
        let sso = config();
        assert_eq!(
            resolve_role(&grants(&["mcsm-viewer", "casbin/mcsm-operator"]), &sso),
            Some(Role::Operator)
        );
        assert_eq!(
            resolve_role(&grants(&["other", "mcsm-admin"]), &sso),
            Some(Role::Admin)
        );
        assert_eq!(
            resolve_role(&grants(&["mcsm-readonly"]), &sso),
            Some(Role::Viewer)
        );
        assert_eq!(resolve_role(&grants(&["admin", "role-admin"]), &sso), None);
        assert_eq!(resolve_role(&[], &sso), None);
    }

    #[test]
    fn bare_names_match_any_owner_but_qualified_names_are_exact() {
        let sso = config();
        // Configured `org/mcsm-admin` matches both forms reported by CasDoor.
        assert_eq!(
            resolve_role(&grants(&["mcsm-admin"]), &sso),
            Some(Role::Admin)
        );
        assert_eq!(
            resolve_role(&grants(&["org/mcsm-admin"]), &sso),
            Some(Role::Admin)
        );
        // A different owner does not satisfy a qualified name.
        assert_eq!(resolve_role(&grants(&["other-org/mcsm-admin"]), &sso), None);
        // Matching is case-sensitive, like CasDoor role names.
        assert_eq!(resolve_role(&grants(&["MCsm-viewer"]), &sso), None);
    }

    #[test]
    fn empty_mapping_grants_nothing() {
        assert_eq!(
            resolve_role(&grants(&["admin"]), &SsoConfig::default()),
            None
        );
    }
}
