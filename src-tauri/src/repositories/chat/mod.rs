//! 会话 / 消息 / 总结的数据访问（core 会话栈专用）。
//!
//! core 模块不允许直接写 SQL，只能调用这里的函数。

pub(crate) mod messages;
pub(crate) mod sessions;
pub(crate) mod summaries;
