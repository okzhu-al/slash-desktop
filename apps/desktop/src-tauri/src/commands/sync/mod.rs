//! Sync Commands — Desktop ↔ Server 同步
//!
//! 实现 Slash Sync Protocol 的客户端侧逻辑：
//! 1. 扫描本地 vault 生成 Merkle hash
//! 2. 与 Server 协商差异
//! 3. 推送/拉取变更文件
//!
//! 模块结构：
//! - client: HTTP 客户端封装（negotiate/push/pull/health/scope）
//! - state: 同步状态持久化（sync_state.json / team_sync_*.json）
//! - path_mapping: 路径映射管理（TeamPathMappingsFile / PARA 反向映射）
//! - helpers: 工具函数（Merkle hash / 文件收集）
//! - team: synchronization for a bound organization

pub mod client;
pub mod helpers;
pub mod path_mapping;
pub mod state;
pub mod team;

mod organization_directories;
