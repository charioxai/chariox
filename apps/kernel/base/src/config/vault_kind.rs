//! The Kind an owner picks for a Vault entry. It decides which uses the entry serves, so a
//! refusal can name the Kind that would serve the use that was asked for.
use super::{
    UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialUse, VaultUseTarget,
    VaultValueKind,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultKind {
    Password,
    ApiKey,
    TwoFactorCode,
    CommandSecret,
    FileSecret,
    PaymentCard,
    MachineLogin,
}

impl VaultKind {
    pub fn from_label(label: &str) -> Option<Self> {
        Some(match label {
            "Password" => Self::Password,
            "API key" => Self::ApiKey,
            "2FA code" => Self::TwoFactorCode,
            "Command secret" => Self::CommandSecret,
            "File secret" => Self::FileSecret,
            "Payment card" => Self::PaymentCard,
            "Machine login" => Self::MachineLogin,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Password => "Password",
            Self::ApiKey => "API key",
            Self::TwoFactorCode => "2FA code",
            Self::CommandSecret => "Command secret",
            Self::FileSecret => "File secret",
            Self::PaymentCard => "Payment card",
            Self::MachineLogin => "Machine login",
        }
    }

    /// Recorded on an entry the owner made, and read back by clients to show its Kind.
    pub fn created_by_kind(self) -> &'static str {
        match self {
            Self::Password => "owner_password",
            Self::ApiKey => "owner_api_key",
            Self::TwoFactorCode => "owner_totp",
            Self::CommandSecret => "owner_command",
            Self::FileSecret => "owner_file",
            Self::PaymentCard => "owner_payment_card",
            Self::MachineLogin => "owner_machine_login",
        }
    }

    /// What an entry of this Kind does, in the words a refusal shows the person.
    fn effect(self) -> &'static str {
        match self {
            Self::Password => "browser fill",
            Self::ApiKey => "Authorization header for its site",
            Self::TwoFactorCode => "browser 2FA code",
            Self::CommandSecret => "command environment or stdin",
            Self::FileSecret => "workspace file",
            Self::PaymentCard => "payments",
            Self::MachineLogin => "sudo on its machine",
        }
    }

    /// The Kind of an entry, read from the uses the kernel gave it.
    pub fn of(credential: &UserCredentialConfig) -> Option<Self> {
        let binding = credential.metadata.as_ref()?.use_binding.as_ref()?;
        match (&binding.target, &credential.injection) {
            (VaultUseTarget::AnySite, _) if binding.value_kind == VaultValueKind::PaymentCard => {
                Some(Self::PaymentCard)
            }
            (VaultUseTarget::Site { .. }, UserCredentialInjectionConfig::Browser)
            | (VaultUseTarget::Wifi { .. }, UserCredentialInjectionConfig::Wifi) => {
                Some(Self::Password)
            }
            (
                VaultUseTarget::Site { .. } | VaultUseTarget::HttpHeader { .. },
                UserCredentialInjectionConfig::Header { .. },
            ) if credential.allowed_uses.contains(&UserCredentialUse::Http) => Some(Self::ApiKey),
            (VaultUseTarget::Totp { .. }, UserCredentialInjectionConfig::Totp(_)) => {
                Some(Self::TwoFactorCode)
            }
            (
                VaultUseTarget::CommandEnvironment { .. } | VaultUseTarget::CommandStdin { .. },
                UserCredentialInjectionConfig::Env,
            ) => Some(Self::CommandSecret),
            (VaultUseTarget::File { .. }, UserCredentialInjectionConfig::File) => {
                Some(Self::FileSecret)
            }
            (VaultUseTarget::MachineLogin { .. }, UserCredentialInjectionConfig::Env) => {
                Some(Self::MachineLogin)
            }
            _ => None,
        }
    }

    /// A saved card and a saved 2FA setup key are stored in their own canonical form: their
    /// value fits no other Kind, and no other value fits them. A Machine login password is only
    /// for sudo on its machine, so it may move to another kernel id but never to another Kind.
    pub fn change_refusal(self, to: Self) -> Option<String> {
        if self.has_own_value() {
            Some(format!(
                "A {} keeps its Kind and Use: its saved value only fits that Kind. Create a new entry for another Kind or use.",
                self.label()
            ))
        } else if to.has_own_value() {
            Some(format!(
                "An entry cannot become a {}: it needs its own kind of value. Create a new entry.",
                to.label()
            ))
        } else if self != to && (self == Self::MachineLogin || to == Self::MachineLogin) {
            Some(
                "A Machine login password is only for sudo on its machine; create a new entry for another Kind."
                    .into(),
            )
        } else {
            None
        }
    }

    fn has_own_value(self) -> bool {
        matches!(self, Self::PaymentCard | Self::TwoFactorCode)
    }

    /// The Kind that serves a use, with that use in the words of `effect`.
    fn serving(requested: UserCredentialUse) -> Option<(Self, &'static str)> {
        match requested {
            UserCredentialUse::Http => Some((Self::ApiKey, "HTTP requests")),
            UserCredentialUse::Browser => Some((Self::Password, "browser fill")),
            UserCredentialUse::Env => Some((Self::CommandSecret, "a command environment or stdin")),
            UserCredentialUse::File => Some((Self::FileSecret, "a workspace file")),
            _ => None,
        }
    }

    /// Row 2989: whether this entry stores a structured username + password site sign-in.
    pub fn is_site_login(credential: &UserCredentialConfig) -> bool {
        credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.use_binding.as_ref())
            .is_some_and(|binding| binding.value_kind == VaultValueKind::SiteLogin)
    }

    /// The refusal for an entry whose Kind does not serve `requested`, naming the Kind the
    /// person can change it to. None when no change of Kind would serve it.
    pub fn refusal_for(
        credential: &UserCredentialConfig,
        requested: UserCredentialUse,
    ) -> Option<String> {
        if Self::is_site_login(credential) {
            return None;
        }
        let current = Self::of(credential)?;
        let (wanted, word) = Self::serving(requested)?;
        if current == wanted || current.change_refusal(wanted).is_some() {
            return None;
        }
        let id = &credential.id;
        let (saved, effect) = (current.label(), current.effect());
        Some(if Self::made_by_owner(credential) {
            format!(
                "credential `{id}` is saved as {saved} ({effect}); change Kind to {} in the Vault to use it for {word}",
                wanted.label(),
            )
        } else {
            format!(
                "credential `{id}` is saved as {saved} ({effect}) and was not made in the Vault window, so its Kind cannot change; {}",
                wanted.new_entry_guidance(word),
            )
        })
    }

    /// How to get an entry that serves `word` when the existing one cannot change Kind. A copy
    /// can only make an HTTP, command or file entry; a Password for browser fill is new.
    fn new_entry_guidance(self, word: &str) -> String {
        match self {
            Self::Password => format!(
                "browser fill needs a new Password entry for the site: the owner saves one in the Vault window, or chariox.vault.generate makes one for a new login ({word})"
            ),
            _ => format!(
                "copy it with chariox.vault.copy_for_use into a new {} entry for {word}",
                self.label()
            ),
        }
    }

    /// Only an entry the owner made in the Vault window can change its Kind and Use in place.
    pub fn made_by_owner(credential: &UserCredentialConfig) -> bool {
        credential
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.created_by_kind.as_deref())
            .is_some_and(|kind| kind.starts_with("owner_"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_login_kind_cannot_convert_to_or_from_other_kinds_but_can_retarget_machine() {
        assert_eq!(
            VaultKind::from_label("Machine login"),
            Some(VaultKind::MachineLogin)
        );
        assert_eq!(VaultKind::MachineLogin.label(), "Machine login");
        assert_eq!(
            VaultKind::MachineLogin.created_by_kind(),
            "owner_machine_login"
        );
        assert_eq!(VaultKind::MachineLogin.effect(), "sudo on its machine");
        assert!(VaultKind::MachineLogin
            .change_refusal(VaultKind::MachineLogin)
            .is_none());
        for other in [
            VaultKind::Password,
            VaultKind::ApiKey,
            VaultKind::CommandSecret,
            VaultKind::FileSecret,
        ] {
            let from_machine = VaultKind::MachineLogin.change_refusal(other).unwrap();
            assert!(
                from_machine.contains("A Machine login password is only for sudo on its machine"),
                "{from_machine}"
            );
            let to_machine = other.change_refusal(VaultKind::MachineLogin).unwrap();
            assert!(
                to_machine.contains("A Machine login password is only for sudo on its machine"),
                "{to_machine}"
            );
        }
        assert!(VaultKind::MachineLogin
            .change_refusal(VaultKind::PaymentCard)
            .is_some());
        assert!(VaultKind::PaymentCard
            .change_refusal(VaultKind::MachineLogin)
            .is_some());
    }
}
