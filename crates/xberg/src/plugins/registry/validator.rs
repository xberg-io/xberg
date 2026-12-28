//! Validator registry implementation.

use super::named::{self, NamedRegistry};
use crate::Result;
use crate::plugins::Validator;
use indexmap::IndexMap;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Registry for validator plugins.
///
/// Manages validators with priority-based execution order.
#[cfg_attr(alef, alef(skip))]
pub struct ValidatorRegistry {
    validators: BTreeMap<i32, IndexMap<String, Arc<dyn Validator>>>,
    generation: u64,
}

impl ValidatorRegistry {
    /// Create a new empty validator registry.
    pub fn new() -> Self {
        Self {
            validators: BTreeMap::new(),
            generation: 0,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a validator is registered. The crate registers none of its own.
    pub(crate) fn has_custom(&self) -> bool {
        !self.validators.is_empty()
    }

    /// Register a validator.
    ///
    /// # Arguments
    ///
    /// * `validator` - The validator to register
    ///
    /// # Errors
    ///
    /// Fails if a validator with the same name is registered at any priority, if the name is
    /// invalid or if `initialize()` fails. [`replace`](Self::replace) swaps a registered validator.
    pub fn register(&mut self, validator: Arc<dyn Validator>) -> Result<()> {
        named::register(self, validator)
    }

    /// Register `validator`, then shut down any validator it displaces under its name.
    ///
    /// Returns `true` when a validator was replaced and `false` when the name was free.
    ///
    /// # Errors
    ///
    /// If the name is invalid or `initialize()` fails, the registry is unchanged. An error from
    /// the displaced validator's `shutdown()` is returned with the new one already registered.
    pub fn replace(&mut self, validator: Arc<dyn Validator>) -> Result<bool> {
        named::replace(self, validator)
    }

    /// Get all validators in priority order.
    ///
    /// # Returns
    ///
    /// Vector of validators in priority order (highest first).
    pub fn get_all(&self) -> Vec<Arc<dyn Validator>> {
        let mut result = Vec::new();

        for (_priority, validators) in self.validators.iter().rev() {
            for validator in validators.values() {
                result.push(Arc::clone(validator));
            }
        }

        result
    }

    /// List all registered validator names.
    pub fn list(&self) -> Vec<String> {
        self.validators
            .values()
            .flat_map(|validators| validators.keys().cloned())
            .collect()
    }

    /// Remove a validator from the registry.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        named::remove(self, name)
    }

    /// Remove every validator and shut each one down, returning the first error.
    pub fn shutdown_all(&mut self) -> Result<()> {
        named::shutdown_all(self)
    }

    /// Drain the registry. Alias for `shutdown_all` used by alef trait-bridge codegen.
    pub fn clear(&mut self) -> Result<()> {
        self.shutdown_all()
    }
}

impl NamedRegistry for ValidatorRegistry {
    type Entry = Arc<dyn Validator>;

    const KIND: &'static str = "Validator";

    fn entry_name(entry: &Self::Entry) -> String {
        entry.name().to_string()
    }

    fn initialize_entry(entry: &Self::Entry) -> Result<()> {
        entry.initialize()
    }

    fn shutdown_entry(entry: &Self::Entry) -> Result<()> {
        entry.shutdown()
    }

    fn same_instance(left: &Self::Entry, right: &Self::Entry) -> bool {
        Arc::ptr_eq(left, right)
    }

    fn entry(&self, name: &str) -> Option<&Self::Entry> {
        self.validators.values().find_map(|validators| validators.get(name))
    }

    fn insert_entry(&mut self, entry: Self::Entry) {
        let name = Self::entry_name(&entry);
        let priority = entry.priority();
        tracing::debug!("Registered validator '{}' with priority {}", name, priority);
        self.validators.entry(priority).or_default().insert(name, entry);
        self.generation = self.generation.wrapping_add(1);
    }

    fn take_entry(&mut self, name: &str) -> Option<Self::Entry> {
        let taken = self
            .validators
            .values_mut()
            .find_map(|validators| validators.shift_remove(name))?;
        self.validators.retain(|_, validators| !validators.is_empty());
        self.generation = self.generation.wrapping_add(1);
        Some(taken)
    }

    fn entry_names(&self) -> Vec<String> {
        self.list()
    }
}

impl Default for ValidatorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::XbergError;
    use crate::core::config::ExtractionConfig;
    use crate::plugins::Plugin;
    use crate::types::ExtractedDocument;
    use async_trait::async_trait;

    struct MockValidator {
        name: String,
        priority: i32,
    }

    impl Plugin for MockValidator {
        fn name(&self) -> &str {
            &self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl Validator for MockValidator {
        async fn validate(&self, _: &ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
            Ok(())
        }

        fn priority(&self) -> i32 {
            self.priority
        }
    }

    #[test]
    fn any_registered_validator_is_custom() {
        let mut registry = ValidatorRegistry::new();
        assert!(!registry.has_custom());
        registry
            .register(Arc::new(MockValidator {
                name: "caller-validator".to_string(),
                priority: 10,
            }))
            .unwrap();
        assert!(registry.has_custom());
        registry.remove("caller-validator").unwrap();
        assert!(!registry.has_custom());
    }

    #[test]
    fn test_validator_registry() {
        let mut registry = ValidatorRegistry::new();

        let high_priority = Arc::new(MockValidator {
            name: "high-priority".to_string(),
            priority: 100,
        });

        let low_priority = Arc::new(MockValidator {
            name: "low-priority".to_string(),
            priority: 10,
        });

        registry.register(high_priority).unwrap();
        registry.register(low_priority).unwrap();

        let validators = registry.get_all();
        assert_eq!(validators.len(), 2);
        assert_eq!(validators[0].name(), "high-priority");
        assert_eq!(validators[1].name(), "low-priority");
    }

    #[test]
    fn test_validator_registry_remove() {
        let mut registry = ValidatorRegistry::new();

        let validator = Arc::new(MockValidator {
            name: "test-validator".to_string(),
            priority: 50,
        });

        registry.register(validator).unwrap();
        assert_eq!(registry.get_all().len(), 1);

        registry.remove("test-validator").unwrap();
        assert_eq!(registry.get_all().len(), 0);
    }

    #[test]
    fn test_validator_registry_default() {
        let registry = ValidatorRegistry::default();
        assert_eq!(registry.get_all().len(), 0);
    }

    #[test]
    fn test_validator_registry_invalid_name_empty() {
        let mut registry = ValidatorRegistry::new();

        let validator = Arc::new(MockValidator {
            name: "".to_string(),
            priority: 50,
        });

        let result = registry.register(validator);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_validator_registry_invalid_name_whitespace() {
        let mut registry = ValidatorRegistry::new();

        let validator = Arc::new(MockValidator {
            name: "my validator".to_string(),
            priority: 50,
        });

        let result = registry.register(validator);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_validator_registry_shutdown_all() {
        let mut registry = ValidatorRegistry::new();

        let validator1 = Arc::new(MockValidator {
            name: "validator1".to_string(),
            priority: 100,
        });

        let validator2 = Arc::new(MockValidator {
            name: "validator2".to_string(),
            priority: 50,
        });

        registry.register(validator1).unwrap();
        registry.register(validator2).unwrap();

        assert_eq!(registry.get_all().len(), 2);

        registry.shutdown_all().unwrap();
        assert_eq!(registry.get_all().len(), 0);
    }

    struct FailingValidator {
        name: String,
        priority: i32,
        fail_on_init: bool,
    }

    impl Plugin for FailingValidator {
        fn name(&self) -> &str {
            &self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            if self.fail_on_init {
                Err(XbergError::Plugin {
                    message: "Validator initialization failed".to_string(),
                    plugin_name: self.name.clone(),
                })
            } else {
                Ok(())
            }
        }
        fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl Validator for FailingValidator {
        async fn validate(&self, _: &ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
            Ok(())
        }

        fn priority(&self) -> i32 {
            self.priority
        }
    }

    #[test]
    fn test_validator_initialization_failure_logs_error() {
        let mut registry = ValidatorRegistry::new();

        let validator = Arc::new(FailingValidator {
            name: "failing-validator".to_string(),
            priority: 50,
            fail_on_init: true,
        });

        let result = registry.register(validator);
        assert!(result.is_err());
        assert_eq!(registry.get_all().len(), 0);
    }

    #[test]
    fn test_validator_invalid_name_empty_logs_warning() {
        let mut registry = ValidatorRegistry::new();

        let validator = Arc::new(MockValidator {
            name: "".to_string(),
            priority: 50,
        });

        let result = registry.register(validator);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_validator_successful_registration_logs_debug() {
        let mut registry = ValidatorRegistry::new();

        let validator = Arc::new(MockValidator {
            name: "valid-validator".to_string(),
            priority: 50,
        });

        let result = registry.register(validator);
        assert!(result.is_ok());
        assert_eq!(registry.get_all().len(), 1);
    }

    #[test]
    fn test_validator_remove_nonexistent_logs_debug() {
        let mut registry = ValidatorRegistry::new();

        let result = registry.remove("nonexistent-validator");
        assert!(result.is_ok());
        assert_eq!(registry.get_all().len(), 0);
    }

    #[test]
    fn test_validator_priority_ordering_reversed() {
        let mut registry = ValidatorRegistry::new();

        let high = Arc::new(MockValidator {
            name: "high-priority".to_string(),
            priority: 100,
        });

        let low = Arc::new(MockValidator {
            name: "low-priority".to_string(),
            priority: 10,
        });

        registry.register(low).unwrap();
        registry.register(high).unwrap();

        let validators = registry.get_all();
        assert_eq!(validators.len(), 2);
        assert_eq!(validators[0].name(), "high-priority");
        assert_eq!(validators[1].name(), "low-priority");
    }

    #[test]
    fn test_validator_multiple_same_priority() {
        let mut registry = ValidatorRegistry::new();

        let validator1 = Arc::new(MockValidator {
            name: "validator-a".to_string(),
            priority: 50,
        });

        let validator2 = Arc::new(MockValidator {
            name: "validator-b".to_string(),
            priority: 50,
        });

        let validator3 = Arc::new(MockValidator {
            name: "validator-c".to_string(),
            priority: 50,
        });

        registry.register(validator1).unwrap();
        registry.register(validator2).unwrap();
        registry.register(validator3).unwrap();

        let validators = registry.get_all();
        assert_eq!(validators.len(), 3);
    }

    #[test]
    fn test_validator_shutdown_empty_registry() {
        let mut registry = ValidatorRegistry::new();
        let result = registry.shutdown_all();
        assert!(result.is_ok());
        assert_eq!(registry.get_all().len(), 0);
    }

    #[test]
    fn test_validator_remove_and_readd() {
        let mut registry = ValidatorRegistry::new();

        let validator = Arc::new(MockValidator {
            name: "test-validator".to_string(),
            priority: 50,
        });

        registry.register(validator.clone()).unwrap();
        assert_eq!(registry.get_all().len(), 1);

        registry.remove("test-validator").unwrap();
        assert_eq!(registry.get_all().len(), 0);

        registry.register(validator).unwrap();
        assert_eq!(registry.get_all().len(), 1);
    }

    #[test]
    fn a_validator_registered_twice_is_rejected_and_replace_keeps_one() {
        struct Counted {
            priority: i32,
            shutdowns: Arc<std::sync::atomic::AtomicUsize>,
        }

        impl Plugin for Counted {
            fn name(&self) -> &str {
                "v"
            }
            fn shutdown(&self) -> Result<()> {
                self.shutdowns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
        }

        #[async_trait]
        impl Validator for Counted {
            async fn validate(&self, _: &ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
                Ok(())
            }
            fn priority(&self) -> i32 {
                self.priority
            }
        }

        let shutdowns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let at = |priority| {
            Arc::new(Counted {
                priority,
                shutdowns: Arc::clone(&shutdowns),
            })
        };
        let mut registry = ValidatorRegistry::new();
        registry.register(at(10)).unwrap();

        let error = registry.register(at(20)).unwrap_err();

        assert!(
            matches!(
                &error,
                XbergError::Plugin { message, .. } if message == "Validator 'v' is already registered"
            ),
            "{error}"
        );
        assert_eq!(registry.get_all().len(), 1);
        assert_eq!(registry.get_all()[0].priority(), 10);

        assert!(registry.replace(at(20)).unwrap());

        assert_eq!(registry.get_all().len(), 1);
        assert_eq!(registry.get_all()[0].priority(), 20);
        assert_eq!(shutdowns.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn validator_registry_generation_advances_on_structural_changes() {
        let mut registry = ValidatorRegistry::new();
        assert_eq!(registry.generation(), 0);

        let validator = Arc::new(MockValidator {
            name: "generation-validator".to_string(),
            priority: 50,
        });
        registry.register(validator).unwrap();
        assert_eq!(registry.generation(), 1);

        registry.remove("generation-validator").unwrap();
        assert_eq!(registry.generation(), 2);

        registry.remove("does-not-exist").unwrap();
        assert_eq!(registry.generation(), 2);
    }
}
