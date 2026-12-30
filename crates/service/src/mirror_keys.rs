use crate::Service;
use open_delay_core::{MirrorKeyStorage, MirrorTarget, Zeroizing};

fn account(route_id: &str, mirror_id: &str, upstream_url: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{route_id}\0{mirror_id}\0{upstream_url}").as_bytes());
    format!(
        "mirror.{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

fn legacy_account(route_id: &str, mirror_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{route_id}\0{mirror_id}").as_bytes());
    format!(
        "mirror.{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

impl Service {
    /// Returns a key only when the mirror still points at the URL for which it was set.
    pub fn mirror_key(&self, route_id: &str, mirror: &MirrorTarget) -> Option<Zeroizing<String>> {
        match mirror.key_storage {
            MirrorKeyStorage::CredentialManager => self
                .secrets
                .get_secret(&account(route_id, &mirror.id, &mirror.upstream_url))
                .ok()?,
            MirrorKeyStorage::SessionOnly => {
                let keys = self
                    .mirror_session_keys
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                keys.get(&account(route_id, &mirror.id, &mirror.upstream_url))
                    .filter(|(url, _)| url == &mirror.upstream_url)
                    .map(|(_, key)| key.clone())
            }
        }
    }

    pub(crate) fn set_mirror_key(
        &self,
        route_id: &str,
        mirror: &MirrorTarget,
        key: &str,
    ) -> Result<(), String> {
        if key.is_empty()
            || key.len() > open_delay_core::MAX_SECRET_BYTES
            || key.chars().any(char::is_control)
        {
            return Err("Invalid mirror key".into());
        }
        match mirror.key_storage {
            MirrorKeyStorage::CredentialManager => {
                let name = account(route_id, &mirror.id, &mirror.upstream_url);
                self.secrets
                    .set_secret(&name, key)
                    .map_err(|_| "Credential store unavailable".to_owned())?;
            }
            MirrorKeyStorage::SessionOnly => {
                self.mirror_session_keys
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        account(route_id, &mirror.id, &mirror.upstream_url),
                        (mirror.upstream_url.clone(), Zeroizing::new(key.to_owned())),
                    );
            }
        }
        self.lock_controller()
            .set_mirror_key_presence(route_id, &mirror.id, true);
        Ok(())
    }

    pub(crate) fn delete_mirror_key(
        &self,
        route_id: &str,
        mirror: &MirrorTarget,
    ) -> Result<(), String> {
        match mirror.key_storage {
            MirrorKeyStorage::CredentialManager => {
                let name = account(route_id, &mirror.id, &mirror.upstream_url);
                let old_name = legacy_account(route_id, &mirror.id);
                let results = [
                    self.secrets.delete_secret(&name),
                    self.secrets.delete_secret(&old_name),
                    self.secrets.delete_secret(&format!("{old_name}.url")),
                ];
                if results.iter().any(Result::is_err) {
                    return Err("Credential store unavailable".into());
                }
            }
            MirrorKeyStorage::SessionOnly => {
                self.mirror_session_keys
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&account(route_id, &mirror.id, &mirror.upstream_url));
            }
        }
        self.lock_controller()
            .set_mirror_key_presence(route_id, &mirror.id, false);
        Ok(())
    }

    pub(crate) fn purge_changed_mirror_keys(
        &self,
        before: &open_delay_core::Config,
        after: &open_delay_core::Config,
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        for route in &before.routes {
            for mirror in &route.mirrors {
                let retained = after
                    .routes
                    .iter()
                    .find(|candidate| candidate.id == route.id)
                    .and_then(|candidate| {
                        candidate.mirrors.iter().find(|next| next.id == mirror.id)
                    })
                    .is_some_and(|next| {
                        next.upstream_url == mirror.upstream_url
                            && next.key_storage == mirror.key_storage
                    });
                if !retained {
                    if let Err(error) = self.delete_mirror_key(&route.id, mirror) {
                        errors.push(format!("{} / {}: {error}", route.id, mirror.id));
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "Could not purge mirror credentials: {}",
                errors.join(", ")
            ))
        }
    }

    pub(crate) fn purge_all_mirror_keys(
        &self,
        config: &open_delay_core::Config,
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        for route in &config.routes {
            for mirror in &route.mirrors {
                if let Err(error) = self.delete_mirror_key(&route.id, mirror) {
                    errors.push(format!("{} / {}: {error}", route.id, mirror.id));
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "Could not purge mirror credentials: {}",
                errors.join(", ")
            ))
        }
    }
}
