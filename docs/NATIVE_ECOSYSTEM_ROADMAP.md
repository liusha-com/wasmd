# Wasmd Wasm 原生生态路线图

> 状态：规划中，非规范性文档  
> 官网：<https://wasmd.com>  
> 最后更新：2026-08-27

Wasmd 不定义任何私有运行时 ABI。运行时能力只通过版本化 WebAssembly
Core 与 WASI 标准暴露；产品层另行定义 Package、Registry 和 Orchestration，
且不能把 Kubernetes、OCI 或特定云厂商接口变成运行时 ABI。

## 分层关系

```text
Wasm Native Orchestration
            |
Wasm Native Registry + Wasm Native Package
            |
  Standard WASI capabilities / wasi:http
            |
        WebAssembly Core
```

## 1. WASI 兼容路线

- 保持 capability-based WASI Preview 1 command 兼容。
- 实现 Component Model、Canonical ABI 和版本化 WIT linking。
- 服务端负载采用标准 `wasi:http/incoming-handler`。
- filesystem、io、clocks、random、sockets 等能力按标准 WASI package/version 协商。
- fuel、deadline、memory、stack 与实例池属于 Wasmd 配置，不伪装成 guest ABI。
- 私有实验不得使用未命名 import 冒充标准 WASI。

## 2. Wasm Native Package

定义 manifest、module/component、资源、入口点、依赖、锁文件、摘要、签名、
provenance、SBOM 和 WASI capability 要求。包格式不直接编码 Registry URL 或
Orchestration 对象。

## 3. Wasm Native Registry

定义 namespace、不可变版本、tag/digest、push/pull/resolve、认证授权、签名、
镜像、缓存、federation、配额和稳定错误码。Registry 可自身编译成标准 WASI
服务，但 HTTP/package 协议不因此成为运行时接口。

## 4. Wasm Native Orchestration

定义 workload、revision、replica、placement、capability grant、资源预算、
健康、重试、更新、回滚、伸缩和多节点信任。调度器通过标准 WASI capability
需求选择运行时，不依赖私有 runtime wire protocol。

## 标准化流程

每条产品规范采用 `Problem Statement → Draft → Experimental → Release Candidate
→ Stable`：先定义术语、非目标和威胁模型，再提供 schema/WIT、测试向量、互操作
实现、安全审查与迁移说明。标准 WASI 接口直接以上游版本为兼容依据，不 fork、
重命名或复制成 Wasmd 私有接口。
