use super::{Selection, Url};
use core_foundation::{
    array::CFArray,
    base::{CFType, CFTypeRef, TCFType},
    boolean::CFBoolean,
    data::CFData,
    dictionary::{CFDictionary, CFDictionaryRef},
    string::{CFString, CFStringRef},
};
use sha2::{Digest, Sha256};

const UNAVAILABLE: &str = "Cannot read a unique unlocked Assist key from Keychain.";

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> i32;
    static kSecClass: CFStringRef;
    static kSecClassGenericPassword: CFStringRef;
    static kSecAttrService: CFStringRef;
    static kSecAttrAccount: CFStringRef;
    static kSecAttrAccessGroup: CFStringRef;
    static kSecUseDataProtectionKeychain: CFStringRef;
    static kSecUseAuthenticationUI: CFStringRef;
    static kSecUseAuthenticationUIFail: CFStringRef;
    static kSecMatchLimit: CFStringRef;
    static kSecMatchLimitAll: CFStringRef;
    static kSecReturnAttributes: CFStringRef;
    static kSecReturnData: CFStringRef;
}

fn matching(
    service: &CFString,
    account: &CFString,
    group: Option<&CFString>,
) -> Result<CFType, String> {
    // Require the data protection Keychain so the no-interaction policy applies
    // to both queries without changing process-wide Keychain settings.
    let query = unsafe {
        let string = |value| CFString::wrap_under_get_rule(value);
        let yes = CFBoolean::true_value();
        let mut pairs = vec![
            (
                string(kSecClass),
                string(kSecClassGenericPassword).into_CFType(),
            ),
            (string(kSecAttrService), service.as_CFType()),
            (string(kSecAttrAccount), account.as_CFType()),
            (string(kSecUseDataProtectionKeychain), yes.as_CFType()),
            (
                string(kSecUseAuthenticationUI),
                string(kSecUseAuthenticationUIFail).into_CFType(),
            ),
        ];
        if let Some(group) = group {
            pairs.push((string(kSecAttrAccessGroup), group.as_CFType()));
            pairs.push((string(kSecReturnData), yes.into_CFType()));
        } else {
            pairs.push((
                string(kSecMatchLimit),
                string(kSecMatchLimitAll).into_CFType(),
            ));
            pairs.push((string(kSecReturnAttributes), yes.into_CFType()));
        }
        CFDictionary::from_CFType_pairs(&pairs)
    };
    let mut result = std::ptr::null();
    crate::assist::check()?;
    let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
    if status != 0 || result.is_null() {
        return Err(UNAVAILABLE.into());
    }
    // CopyMatching transfers ownership of the result to the caller.
    Ok(unsafe { CFType::wrap_under_create_rule(result) })
}

pub(super) fn lookup(endpoint: &Url, selection: &Selection) -> Result<String, String> {
    let profile = selection
        .profile
        .as_ref()
        .map(|id| format!("profile:{id}"))
        .unwrap_or_else(|| "default".into());
    let digest = hex::encode(Sha256::digest(endpoint.as_str().as_bytes()));
    let service = CFString::new(&format!("mage-assist:{profile}:{digest}"));
    let account = CFString::new(&profile);

    // Keychain does not support returning all matching password data. Check
    // uniqueness across access groups first, then pin the one matching group.
    let items = matching(&service, &account, None)?
        .downcast_into::<CFArray>()
        .ok_or(UNAVAILABLE)?;
    if items.len() != 1 {
        return Err(UNAVAILABLE.into());
    }
    let item = items.get(0).ok_or(UNAVAILABLE)?;
    // Keychain owns the attributes through the array and dictionary, respectively.
    let attrs = unsafe { CFType::wrap_under_get_rule(*item) }
        .downcast_into::<CFDictionary>()
        .ok_or(UNAVAILABLE)?;
    let value = attrs
        .find(unsafe { kSecAttrAccessGroup.cast() })
        .ok_or(UNAVAILABLE)?;
    let group = unsafe { CFType::wrap_under_get_rule(*value) }
        .downcast_into::<CFString>()
        .filter(|group| group.char_len() > 0)
        .ok_or(UNAVAILABLE)?;
    let data = matching(&service, &account, Some(&group))?
        .downcast_into::<CFData>()
        .ok_or(UNAVAILABLE)?;
    let bytes = data.bytes();
    if bytes.is_empty() || bytes.len() > 8192 || !bytes.iter().all(u8::is_ascii_graphic) {
        return Err(UNAVAILABLE.into());
    }
    crate::assist::check()?;
    String::from_utf8(bytes.to_vec()).map_err(|_| UNAVAILABLE.into())
}
