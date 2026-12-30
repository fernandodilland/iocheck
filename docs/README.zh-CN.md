# iocheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [日本語](README.ja.md) · **简体中文**

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![crates.io downloads](https://img.shields.io/crates/d/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![docs.rs](https://img.shields.io/docsrs/iocheck?style=social&logo=docsdotrs)](https://docs.rs/iocheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/iocheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/iocheck/actions/workflows/ci.yml)

在测试中检查你的 `AsyncRead` 或 `AsyncWrite` 是否遵守 tokio 的规则。

包装连接的类型，例如用来加密、压缩、计数或限速的包装器，可能编译通过，在连接很快时也能正常工作，但连接很慢时却会卡住、重复字节，或者丢掉最后几个字节。它违反的那些规则只写在文档里。

## 用法

```sh
cargo add --dev iocheck
```

告诉它如何在一个连接之上创建你的类型：

```rust
#[test]
fn it_keeps_the_rules() {
    iocheck::writer(|inner| MyWriter::new(inner)).assert();
}
```

它会创建 486 个，每个都配有一个会暂停、会分块接收字节或者会出错的连接，然后指出违反了哪条规则，以及发生在什么时候：

```text
it does not keep the rules:
- PendingWithData: poll_write returned Pending, so it did not take bytes, but the connection received
  10 bytes, and it had taken only 1 (after 1 byte, with an input of 100 bytes, with pauses)
```

（“`poll_write` 返回了 `Pending`，也就是说它没有接收字节，但连接却收到了 10 个字节，而它此前只接收了 1 个”）

| 你有什么 | 函数 |
|---|---|
| 原样传递字节的读取器或写入器 | `reader`、`writer` |
| 同一个类型兼有两者 | `stream`，它还会在一个任务中读取，同时在另一个任务中写入 |
| 会改变字节的写入器，以及把字节还原的读取器 | `pipe` |
| 只有写入器 | `writer_with`，要提供一个函数来解码写入的内容 |
| 只有读取器，或者不包装连接的读取器 | `reader_with`，要提供输入以及它应当给出的内容 |

```rust
iocheck::pipe(|inner| Encrypt::new(inner, KEY), |inner| Decrypt::new(inner, KEY)).assert();
```

如果想查看它发现了什么而不触发 panic，请用 `errors()` 代替 `assert()`。完整的例子见 [masked.rs](../examples/masked.rs)。

## 它检查什么

- 返回 `Pending` 之后，它保存最后一次调用的 waker，并且唤醒的就是这一个。
- `Pending` 表示它没有接收也没有给出任何字节。调用方下次可能会带来不同的字节。
- 无论缓冲区多大，所有字节都会到达，只到达一次，并且顺序不变。
- 只有当接收的内容全部到达，并且连接已经刷新或关闭时，`poll_flush` 和 `poll_shutdown` 才会完成。
- 连接的错误不会被隐藏。
- 结束之后不再有字节，缓冲区中原有的字节也不会改变。
- 它不会 panic，而且一定会结束：不会没完没了地调用连接、给出字节或发送字节。连接在一条消息中途结束时也是如此。

这些规则来自 [`AsyncRead`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncRead.html) 和 [`AsyncWrite`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncWrite.html) 的文档。

## 它发现了什么

它在 13 个已发布的 crate 的包装器上试过。其中三个违反了某条规则，每一处都在不使用本库的情况下得到了确认：

| Crate | 会发生什么 |
|---|---|
| `async-compression` 0.4.56 | 如果在没有新字节的情况下多次调用用于写入的 `ZstdDecoder` 的 `poll_flush`，就会失败，连接很慢时正是这样（[已有修复](https://github.com/Nullus157/async-compression/pull/539)，已在 0.4.57 中发布）。在 `poll_flush` 之后，`BzEncoder` 写入的内容仍然无法读取 |
| `tokio-netem` 0.1.1 | `SlicedWriter` 写入了数据，却返回 `Pending`。下一次调用返回的是之前的数量：缓冲区只有 1 个字节，却返回 3 |
| `async-encrypted-stream` 0.2.1 | 如果最后的字节还在等待，`poll_shutdown` 会把它们丢掉 |

其他的是 `countio`、`peekable`、`tokio-io-timeout`、`async-compat`、`tokio-util`、`hyper-util`、`tokio-io-rewind`、`lagswitch`、`hashing-reader` 和 `async-io-throttling`。

## 使用之前

- 它针对的是**实现**读取器或写入器的代码。要测试使用它们的代码，可以用按脚本运行的连接：[tokio-test](https://crates.io/crates/tokio-test) 和 [partial-io](https://crates.io/crates/partial-io)。
- 它无法完成握手。请用固定的密钥检查握手之后的部分。
- 它不知道字节加密或压缩得对不对，只知道它们能还原。
- 如果消息不完整，而你的读取器没有报错就结束了，它不会告诉你。
- 如果你的类型需要运行时，请在 `runtime.enter()` 中调用它，并使用多于一个线程的运行时。它在结束之前不会把控制权交还给运行时。
- 它会创建你的类型 486 次，`stream` 和 `pipe` 还会更多。如果创建起来很慢，或者每次调用都要等待定时器，测试就会很慢：请使用较低的压缩级别，或者较高的限速值。
- `futures` 的 trait 可以通过 [tokio-util 的适配器](https://docs.rs/tokio-util/latest/tokio_util/compat/index.html)使用。
- 对于 HTTP 的消息体，有 [bodycheck](https://crates.io/crates/bodycheck)；对于 tower 的服务，有 [readycheck](https://crates.io/crates/readycheck)。

像在测试中那样不开启优化时，`reader` 用了 0.02 秒，`pipe` 用了 0.06 秒，`stream` 用了 0.07 秒。

## 它是如何测试的

- 每种错误都有一个对应的读取器或写入器，它必须说出违反了哪条规则。
- 无论缓冲区多大，tokio 自带的读取器和写入器都必须通过，在另一个任务中工作的读取器也必须通过。
- 连接本身的行为也会检查：它在哪里出错、怎样分块、在哪里暂停。

## 最低支持的 Rust 版本

Rust 1.88。它只依赖 `tokio`，并启用 feature `rt`。

## 参与贡献

欢迎提交 bug 报告、想法和 pull request。请先阅读 [CONTRIBUTING.md](../CONTRIBUTING.md)，有问题请到 [Discussions](https://github.com/fernandodilland/iocheck/discussions) 提问。

## 许可证

[iocheck](https://github.com/fernandodilland/iocheck) 基于 [MIT 许可证](../LICENSE)发布。Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland)。
