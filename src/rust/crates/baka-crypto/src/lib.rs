//! baka-crypto — QMC2 + CENC 流式解密核心（纯计算，无 I/O）。
//!
//! 逐字节移植自 BakaMusic (Electron) 的两个 C++ N-API 原生模块：
//!
//! - `native/qmc2/`（ekey V1/V2 解密 → QQ-TEA；QMC2 流解密 → MapL / RC4）
//! - `native/ence/`（AES-128 + AES-CTR；MP4 [enca] moov 重写为明文头）
//!
//! 每个算法都有 `tests/vectors.json` 中的黄金向量背书——该文件由参考项目
//! 已编译好的 `qmc2.node` / `ence.node` 生成，Rust 移植必须逐字节复现。
//!
//! 设计约束（对齐 workspace 纪律）：
//! - 零 I/O、零外部依赖、无 tokio。流式代理（HTTP + 会话 + Range）在
//!   `baka-proxy`，这里只有 `decrypt()` 与 `parse_header()` 这类纯函数。
//! - 解密是**无状态**的：QMC2 的 RC4 密钥流在构造时预生成，CENC 的样本表
//!   在构造时解析，之后任意偏移 / 任意并发调用 `decrypt` 都安全。

pub mod cenc;
pub mod qmc2;

pub use cenc::{CencDecoder, CencInfo};
pub use qmc2::{Qmc2Decoder, decrypt_ekey};
