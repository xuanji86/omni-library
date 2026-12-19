//! This one generic password is shared with previous desktop builds. No lookup
//! runs during startup, status, search, fallback, or a catalog switch.
use super::Session;
use crate::{require, Result};
use core_foundation::{
    base::TCFType,
    data::CFData,
    dictionary::CFDictionary,
    string::{CFString, CFStringRef},
};
use security_framework::passwords::{delete_generic_password, get_generic_password};
use security_framework_sys::{
    access_control::kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
    base::errSecItemNotFound,
    item::{kSecAttrAccount, kSecAttrService, kSecClass, kSecClassGenericPassword, kSecValueData},
    keychain_item::{SecItemAdd, SecItemUpdate},
};

const SERVICE: &str = "org.omnilibrary.desktop.eapi";
// The original location keeps its existing keychain account. Secondary
// libraries must never delete or replace that entry, even on logout.
fn account(home: &std::path::Path) -> String {
    // A removable drive can vanish between validation and a keychain call.
    // Missing markers must never redirect that call to the original account.
    let primary = std::env::var_os("HOME").map(|h| {
        std::path::PathBuf::from(h).join("Library/Application Support/org.omnilibrary.desktop")
    });
    if primary.as_deref() != Some(home) {
        use sha2::{Digest, Sha256};
        format!(
            "session-{}",
            crate::hex_digest(Sha256::digest(home.as_os_str().as_encoded_bytes()))
        )
    } else {
        "session-v1".to_owned()
    }
}

pub(super) fn read(home: &std::path::Path) -> Result<Session> {
    let raw = get_generic_password(SERVICE, &account(home)).map_err(|e| {
        if e.code() == errSecItemNotFound {
            "未找到当前域名的已保存会话"
        } else {
            "无法访问系统钥匙串"
        }
    })?;
    require((1..=8192).contains(&raw.len()), "钥匙串记录无效")?;
    serde_json::from_slice(&raw).map_err(|_| "钥匙串记录无效".into())
}

pub(super) fn delete(home: &std::path::Path) -> Result<()> {
    match delete_generic_password(SERVICE, &account(home)) {
        Ok(()) => Ok(()),
        Err(e) if e.code() == errSecItemNotFound => Ok(()),
        Err(e) => Err(format!("无法访问系统钥匙串（{}）", e.code()).into()),
    }
}

// security-framework-sys exports the protection value but not this key.
// Existing items must retain their ACL and stay in the same macOS keychain.
extern "C" {
    static kSecAttrAccessible: CFStringRef;
}

pub(super) fn save(home: &std::path::Path, session: &Session) -> Result<()> {
    let data = CFData::from_buffer(&serde_json::to_vec(session)?);
    // SAFETY: the keys are static Security framework CFStrings. The dictionaries
    // retain each value and outlive the corresponding synchronous SecItem call.
    let status = unsafe {
        let cf = |s| CFString::wrap_under_get_rule(s);
        let mut query = vec![
            (cf(kSecClass), cf(kSecClassGenericPassword).into_CFType()),
            (cf(kSecAttrService), CFString::from(SERVICE).into_CFType()),
            (
                cf(kSecAttrAccount),
                CFString::from(account(home).as_str()).into_CFType(),
            ),
        ];
        let value = (cf(kSecValueData), data.into_CFType());
        let existing = CFDictionary::from_CFType_pairs(&query);
        let update = CFDictionary::from_CFType_pairs(std::slice::from_ref(&value));
        let status = SecItemUpdate(existing.as_concrete_TypeRef(), update.as_concrete_TypeRef());
        if status == errSecItemNotFound {
            query.push(value);
            query.push((
                cf(kSecAttrAccessible),
                cf(kSecAttrAccessibleWhenUnlockedThisDeviceOnly).into_CFType(),
            ));
            let create = CFDictionary::from_CFType_pairs(&query);
            SecItemAdd(create.as_concrete_TypeRef(), std::ptr::null_mut())
        } else {
            status
        }
    };
    require(status == 0, &format!("无法访问系统钥匙串（{status}）"))
}
