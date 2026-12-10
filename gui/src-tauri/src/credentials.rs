use std::sync::Mutex;

/// AI Key 仅属于当前应用进程，不访问系统凭据存储或配置文件。
#[derive(Default)]
pub(crate) struct SessionApiKey(Mutex<Option<String>>);

impl SessionApiKey {
    pub(crate) fn get(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }

    pub(crate) fn is_configured(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
    }

    pub(crate) fn replace(&self, value: Option<String>) {
        *self.0.lock().unwrap() = value;
    }
}
