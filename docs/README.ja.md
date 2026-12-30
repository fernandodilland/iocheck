# iocheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · **日本語** · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![crates.io downloads](https://img.shields.io/crates/d/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![docs.rs](https://img.shields.io/docsrs/iocheck?style=social&logo=docsdotrs)](https://docs.rs/iocheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/iocheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/iocheck/actions/workflows/ci.yml)

あなたの `AsyncRead` や `AsyncWrite` が tokio の規則を守っているかをテストで確認します。

暗号化、圧縮、計数、制限などのために接続を包むラッパーは、コンパイルが通り、速い接続では動いていても、遅い接続では止まったままになったり、バイトを繰り返したり、最後のバイトを失ったりすることがあります。そのとき破っている規則は、ドキュメントに書かれているだけです。

## 使い方

```sh
cargo add --dev iocheck
```

接続を包んであなたの型を作る方法を渡します。

```rust
#[test]
fn it_keeps_the_rules() {
    iocheck::writer(|inner| MyWriter::new(inner)).assert();
}
```

それを 486 個作り、途中で止まる接続、バイトを少しずつ受け取る接続、失敗する接続のどれかをそれぞれに渡して、どの規則がいつ破られたかを示します。

```text
it does not keep the rules:
- PendingWithData: poll_write returned Pending, so it did not take bytes, but the connection received
  10 bytes, and it had taken only 1 (after 1 byte, with an input of 100 bytes, with pauses)
```

（「`poll_write` が `Pending` を返したので、バイトは受け取られていないはずです。しかし接続には 10 バイトが届いていて、それまでに受け取られていたのは 1 バイトだけでした」という意味です）

| テストしたいもの | 関数 |
|---|---|
| 同じバイトをそのまま渡すリーダーかライター | `reader`、`writer` |
| 両方を備えた一つの型 | `stream`。一つのタスクで読みながら、別のタスクで書くことも試します |
| バイトを変換するライターと、それを元に戻すリーダー | `pipe` |
| ライターだけ | `writer_with`。書き込まれたものをデコードする関数を渡します |
| リーダーだけ、または接続を包まないリーダー | `reader_with`。入力と、得られるはずのものを渡します |

```rust
iocheck::pipe(|inner| Encrypt::new(inner, KEY), |inner| Decrypt::new(inner, KEY)).assert();
```

パニックさせずに、見つかったものを調べるには、`assert()` の代わりに `errors()` を使います。完全な例は [masked.rs](../examples/masked.rs) にあります。

## 確認する内容

- `Pending` の後は、最後の呼び出しの waker を保持し、それを起こすこと。
- `Pending` を返したら、バイトを一つも受け取らず、渡してもいないこと。呼び出し側は、次に別のバイトを持ってくることがあります。
- バッファーがどんな大きさでも、すべてのバイトが一度だけ、順番どおりに届くこと。
- `poll_flush` と `poll_shutdown` は、受け取ったものがすべて届き、接続がフラッシュまたはシャットダウンされてから完了すること。
- 接続のエラーを隠さないこと。
- 終わりの後にバイトが出てこないこと。また、すでにバッファーにあったバイトを変えないこと。
- パニックせず、必ず終わること。接続の呼び出しやバイトの受け渡しを、いつまでも繰り返してはいけません。接続がメッセージの途中で終わる場合も同じです。

これらの規則は、[`AsyncRead`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncRead.html) と [`AsyncWrite`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncWrite.html) のドキュメントに基づいています。

## 見つかったもの

公開されている 13 個のクレートのラッパーで試しました。そのうち三つが規則を破っていて、どれもこのクレートを使わずに再確認しました。

| クレート | 起きること |
|---|---|
| `async-compression` 0.4.56 | 書き込み側の `ZstdDecoder` の `poll_flush` は、遅い接続のときのように、新しいバイトがないまま何度も呼ばれると失敗します（[修正](https://github.com/Nullus157/async-compression/pull/539)はありますが、まだ公開されていません）。`poll_flush` の後でも、`BzEncoder` が書いたものはまだ読めません |
| `tokio-netem` 0.1.1 | `SlicedWriter` は、書き込んだのに `Pending` を返します。次の呼び出しは前の数を返します。1 バイトのバッファーに対して 3 です |
| `async-encrypted-stream` 0.2.1 | 最後のバイトが待機中だと、`poll_shutdown` がそれを失います |

ほかに試したのは、`countio`、`peekable`、`tokio-io-timeout`、`async-compat`、`tokio-util`、`hyper-util`、`tokio-io-rewind`、`lagswitch`、`hashing-reader`、`async-io-throttling` です。

## 使う前に

- リーダーやライターを**実装する**コードのためのものです。それらを使うコードのテストには、台本どおりに動く接続を提供する [tokio-test](https://crates.io/crates/tokio-test) と [partial-io](https://crates.io/crates/partial-io) があります。
- ハンドシェイクはできません。固定の鍵を使って、その後の部分を確認してください。
- バイトが正しく暗号化または圧縮されているかは分かりません。分かるのは、元に戻ることだけです。
- メッセージが途中までしかないのに、リーダーがエラーを出さずに終わっても、それは知らせません。
- ランタイムが必要なものは、スレッドが二つ以上あるランタイムを用意し、`runtime.enter()` の中で呼び出してください。終わるまで、ランタイムに制御を戻しません。
- 対象を 486 回作ります。`stream` と `pipe` ではさらに多くなります。作るのに時間がかかるものや、呼び出しのたびにタイマーを待つものでは、テストが遅くなります。圧縮レベルを下げるか、制限の値を大きくしてください。
- `futures` のトレイトは、[tokio-util のアダプター](https://docs.rs/tokio-util/latest/tokio_util/compat/index.html)を通して使えます。
- HTTP の本文には [bodycheck](https://crates.io/crates/bodycheck)、tower のサービスには [readycheck](https://crates.io/crates/readycheck) があります。

テストと同じく最適化なしで、`reader` は 0.02 秒、`pipe` は 0.06 秒、`stream` は 0.07 秒かかりました。

## テスト方法

- 間違いの種類ごとにリーダーかライターがあり、どの規則を破っているかを示せなければなりません。
- tokio のリーダーとライターは、バッファーがどんな大きさでも合格しなければなりません。別のタスクで処理するリーダーも同じです。
- 接続そのものの動作も確認します。どこで失敗するか、どう分割するか、どこで止まるかです。

## サポートする最小の Rust バージョン

Rust 1.88 です。依存するのは、フィーチャー `rt` を有効にした `tokio` だけです。

## コントリビューション

バグ報告、アイデア、プルリクエストを歓迎します。まず [CONTRIBUTING.md](../CONTRIBUTING.md) をお読みください。質問には [Discussions](https://github.com/fernandodilland/iocheck/discussions) をご利用ください。

## ライセンス

[iocheck](https://github.com/fernandodilland/iocheck) は [MIT ライセンス](../LICENSE)の下で公開されています。Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
