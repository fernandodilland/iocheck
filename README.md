# iocheck

**English** · [Español](docs/README.es.md) · [Português](docs/README.pt-BR.md) · [Français](docs/README.fr.md) · [Deutsch](docs/README.de.md) · [日本語](docs/README.ja.md) · [简体中文](docs/README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](LICENSE)
[![crates.io version](https://img.shields.io/crates/v/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![crates.io downloads](https://img.shields.io/crates/d/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![docs.rs](https://img.shields.io/docsrs/iocheck?style=social&logo=docsdotrs)](https://docs.rs/iocheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/iocheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/iocheck/actions/workflows/ci.yml)

Check in a test that your `AsyncRead` or `AsyncWrite` keeps the rules of tokio.

A wrapper around a connection, such as one that encrypts, compresses, counts or limits, can compile and
work with a fast connection, and then hang, repeat bytes or lose the last ones with a slow one. The rules
that it breaks are only written in the documentation.

## Usage

```sh
cargo add --dev iocheck
```

Tell it how to make yours around a connection:

```rust
#[test]
fn it_keeps_the_rules() {
    iocheck::writer(|inner| MyWriter::new(inner)).assert();
}
```

It makes 486 of them, each with a connection that pauses, takes the bytes in pieces or fails, and it says
which rule is broken and when:

```text
it does not keep the rules:
- PendingWithData: poll_write returned Pending, so it did not take bytes, but the connection received
  10 bytes, and it had taken only 1 (after 1 byte, with an input of 100 bytes, with pauses)
```

| What you have | Function |
|---|---|
| A reader or a writer that gives the same bytes | `reader`, `writer` |
| Both in the same type | `stream`, which also reads in one task while another one writes |
| A writer that changes the bytes, and the reader that gives them back | `pipe` |
| Only the writer | `writer_with`, with a function that decodes what was written |
| Only the reader, or one that does not wrap a connection | `reader_with`, with an input and what it has to give |

```rust
iocheck::pipe(|inner| Encrypt::new(inner, KEY), |inner| Decrypt::new(inner, KEY)).assert();
```

To see what it found without a panic, use `errors()` instead of `assert()`. There is a complete example in
[masked.rs](examples/masked.rs).

## What it checks

- After `Pending`, it keeps the waker of the last call, and that is the one that is woken.
- `Pending` means that it did not take or give any bytes. The caller can come back with different ones.
- All the bytes arrive, once and in order, with buffers of any size.
- `poll_flush` and `poll_shutdown` end only when everything that was taken has arrived, and the connection was
  flushed or shut down.
- An error of the connection is not hidden.
- After the end there are no more bytes, and the ones that were already in the buffer do not change.
- It does not panic, and it ends: it does not call the connection, or give or send bytes, again and again. The
  same goes for a connection that ends in the middle of a message.

These rules come from the documentation of
[`AsyncRead`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncRead.html) and
[`AsyncWrite`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncWrite.html).

## What it found

It was tried on the wrappers of 13 published crates. Three of them break a rule, and each case was confirmed
without this library:

| Crate | What happens |
|---|---|
| `async-compression` 0.4.56 | `poll_flush` of the `ZstdDecoder` that writes fails if it is called many times without new bytes, as with a slow connection ([there is a fix](https://github.com/Nullus157/async-compression/pull/539), published in 0.4.57). After `poll_flush`, what `BzEncoder` wrote cannot be read yet |
| `tokio-netem` 0.1.1 | `SlicedWriter` writes and returns `Pending`. The next call returns the earlier count: 3, for a buffer of 1 byte |
| `async-encrypted-stream` 0.2.1 | `poll_shutdown` loses the last bytes if they were waiting |

The others were `countio`, `peekable`, `tokio-io-timeout`, `async-compat`, `tokio-util`, `hyper-util`,
`tokio-io-rewind`, `lagswitch`, `hashing-reader` and `async-io-throttling`.

## Before you use it

- It is for code that **implements** a reader or a writer. To test code that uses them, there are
  connections that follow a script: [tokio-test](https://crates.io/crates/tokio-test) and
  [partial-io](https://crates.io/crates/partial-io).
- It cannot do a handshake. Check what comes after it, with a fixed key.
- It does not know whether the bytes are encrypted or compressed well, only that they come back.
- If your reader ends without an error when a message is not complete, it does not tell you.
- If yours needs a runtime, call it inside `runtime.enter()`, with a runtime of more than one thread. It does
  not return to the runtime until it ends.
- It makes yours 486 times, and `stream` and `pipe` more. If yours is slow to make, or waits for a timer in
  each call, the test is slow: use a lower compression level, or a high limit.
- The traits of `futures` work with the
  [adapters of tokio-util](https://docs.rs/tokio-util/latest/tokio_util/compat/index.html).
- For the bodies of HTTP there is [bodycheck](https://crates.io/crates/bodycheck), and for the services of
  tower, [readycheck](https://crates.io/crates/readycheck).

Without optimizations, as in a test, `reader` took 0.02 s, `pipe` 0.06 s and `stream` 0.07 s.

## How it is tested

- There is a reader or a writer with each mistake, and it has to say which rule it breaks.
- Those of tokio have to pass, with buffers of any size, and so does a reader that works in another task.
- What the connection itself does is also checked: where it fails, its pieces and its pauses.

## Minimum supported Rust version

Rust 1.88. It only depends on `tokio`, with the feature `rt`.

## Contributing

Bug reports, ideas and pull requests are welcome. Read
[CONTRIBUTING.md](CONTRIBUTING.md) first, and use
[Discussions](https://github.com/fernandodilland/iocheck/discussions) for questions.

## License

[iocheck](https://github.com/fernandodilland/iocheck) is released under the [MIT license](LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
