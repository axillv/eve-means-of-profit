//! The app's entries in the macOS login keychain.
//!
//! These calls are used instead of the `keyring` crate's because that one reads an entry before it
//! saves it, which makes macOS ask again, and cannot delete an entry another build wrote.

use security_framework::base::Error;
use security_framework::item::{ItemClass, ItemSearchOptions, Limit, Reference, SearchResult};
use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
use security_framework::os::macos::keychain_item::SecKeychainItem;

use crate::secrets::SERVICE;
use crate::shared_logins::{Entries, EntryError, Listed};

const USER_CANCELED: i32 = -128;
const AUTH_FAILED: i32 = -25293;
const DUPLICATE_ITEM: i32 = -25299;
const ITEM_NOT_FOUND: i32 = -25300;

fn entry_error(error: Error) -> EntryError {
    match error.code() {
        ITEM_NOT_FOUND => EntryError::NotFound,
        DUPLICATE_ITEM => EntryError::Exists,
        USER_CANCELED | AUTH_FAILED => EntryError::Refused(error.to_string()),
        _ => EntryError::Failed(error.to_string()),
    }
}

/// The user's login keychain, where every version of the app keeps its entries.
pub(crate) struct MacKeychain;

impl MacKeychain {
    fn keychain() -> Result<SecKeychain, EntryError> {
        SecKeychain::default_for_domain(SecPreferencesDomain::User).map_err(entry_error)
    }

    /// The entry without its text, or `None` when there is none.
    fn item(account: &str) -> Result<Option<SecKeychainItem>, EntryError> {
        let mut options = ItemSearchOptions::new();
        options
            .keychains(&[Self::keychain()?])
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .account(account)
            .load_refs(true);
        match options.search().map_err(entry_error) {
            Ok(found) => Ok(found.into_iter().find_map(|result| {
                if let SearchResult::Ref(Reference::KeychainItem(item)) = result {
                    Some(item)
                } else {
                    None
                }
            })),
            Err(EntryError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl Entries for MacKeychain {
    fn list(&self) -> Result<Vec<Listed>, EntryError> {
        let mut options = ItemSearchOptions::new();
        options
            .keychains(&[Self::keychain()?])
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .limit(Limit::All)
            .load_attributes(true);
        let found = match options.search().map_err(entry_error) {
            Ok(found) => found,
            Err(EntryError::NotFound) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(found
            .iter()
            .filter_map(SearchResult::simplify_dict)
            .filter_map(|mut attributes| {
                Some(Listed {
                    account: attributes.remove("acct")?,
                    changed: attributes.remove("mdat").unwrap_or_default(),
                })
            })
            .collect())
    }

    fn read(&self, account: &str) -> Result<String, EntryError> {
        let keychain = Self::keychain()?;
        let (text, _) = keychain
            .find_generic_password(SERVICE, account)
            .map_err(entry_error)?;
        // Damaged text is given as it is: the caller then finds no logins in it.
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    fn add(&self, account: &str, text: &str) -> Result<(), EntryError> {
        Self::keychain()?
            .add_generic_password(SERVICE, account, text.as_bytes())
            .map_err(entry_error)
    }

    fn delete(&self, account: &str) -> Result<(), EntryError> {
        Self::item(account)?.ok_or(EntryError::NotFound)?.delete();
        // The call above does not say whether it worked.
        match Self::item(account)? {
            None => Ok(()),
            Some(_) => Err(EntryError::Failed(
                "an old entry could not be deleted".to_owned(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use security_framework::base::Error;

    use super::*;

    #[test]
    fn real_keychain_error_codes_map_to_the_store_errors() {
        assert_eq!(entry_error(Error::from_code(-25_300)), EntryError::NotFound);
        assert_eq!(entry_error(Error::from_code(-25_299)), EntryError::Exists);
        assert!(matches!(
            entry_error(Error::from_code(-128)),
            EntryError::Refused(_)
        ));
        assert!(matches!(
            entry_error(Error::from_code(-25_293)),
            EntryError::Refused(_)
        ));
        assert!(matches!(
            entry_error(Error::from_code(-1)),
            EntryError::Failed(_)
        ));
    }
}
