use std::sync::Mutex;

/// AI Key 的进程内缓存；持久化由 settings.json 负责（文件权限 600），不访问系统凭据存储。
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
