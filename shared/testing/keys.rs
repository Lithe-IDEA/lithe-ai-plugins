//! The credentials of a test, kept in memory.

use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::saved_providers::KeyStore;

#[derive(Default)]
pub struct Keys {
    pub kept: RefCell<BTreeMap<String, String>>,
    /// Whether every request fails.
    pub broken: bool,
}

impl Keys {
    fn working(&self) -> Result<(), ()> {
        if self.broken {
            Err(())
        } else {
            Ok(())
        }
    }
}

impl KeyStore for Keys {
    fn get(&self, key: &str) -> Result<Option<String>, ()> {
        self.working()?;
        Ok(self.kept.borrow().get(key).cloned())
    }

    fn set(&self, key: &str, secret: &str) -> Result<(), ()> {
        self.working()?;
        self.kept.borrow_mut().insert(key.into(), secret.into());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), ()> {
        self.working()?;
        self.kept.borrow_mut().remove(key);
        Ok(())
    }
}
