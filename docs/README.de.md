# iocheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · **Deutsch** · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![crates.io downloads](https://img.shields.io/crates/d/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![docs.rs](https://img.shields.io/docsrs/iocheck?style=social&logo=docsdotrs)](https://docs.rs/iocheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/iocheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/iocheck/actions/workflows/ci.yml)

Prüfe in einem Test, dass dein `AsyncRead` oder `AsyncWrite` die Regeln von tokio einhält.

Ein Wrapper um eine Verbindung, der etwa verschlüsselt, komprimiert, zählt oder begrenzt, kann kompilieren und mit
einer schnellen Verbindung funktionieren, mit einer langsamen aber hängen bleiben, Bytes wiederholen oder die letzten
verlieren. Die Regeln, die er verletzt, stehen nur in der Dokumentation.

## Verwendung

```sh
cargo add --dev iocheck
```

Sag ihm, wie man deinen um eine Verbindung herum baut:

```rust
#[test]
fn it_keeps_the_rules() {
    iocheck::writer(|inner| MyWriter::new(inner)).assert();
}
```

Es baut 486 davon, jeden mit einer Verbindung, die Pausen macht, die Bytes in Stücken annimmt oder einen Fehler
liefert, und sagt, welche Regel verletzt wird und wann:

```text
it does not keep the rules:
- PendingWithData: poll_write returned Pending, so it did not take bytes, but the connection received
  10 bytes, and it had taken only 1 (after 1 byte, with an input of 100 bytes, with pauses)
```

(„`poll_write` gab `Pending` zurück, hat also keine Bytes angenommen, aber die Verbindung bekam 10, und angenommen
hatte es erst 1“)

| Was du hast | Funktion |
|---|---|
| Einen Reader oder Writer, der dieselben Bytes liefert | `reader`, `writer` |
| Beide im selben Typ | `stream`, das auch in einem Task liest, während ein anderer schreibt |
| Einen Writer, der die Bytes verändert, und den Reader, der sie wiederherstellt | `pipe` |
| Nur den Writer | `writer_with`, mit einer Funktion, die das Geschriebene dekodiert |
| Nur den Reader oder einen, der keine Verbindung umhüllt | `reader_with`, mit einer Eingabe und dem, was er liefern muss |

```rust
iocheck::pipe(|inner| Encrypt::new(inner, KEY), |inner| Decrypt::new(inner, KEY)).assert();
```

Um ohne Panic zu sehen, was es gefunden hat, nimm `errors()` statt `assert()`. Ein vollständiges Beispiel steht in
[masked.rs](../examples/masked.rs).

## Was es prüft

- Nach `Pending` bleibt der Waker des letzten Aufrufs gespeichert, und genau der wird geweckt.
- `Pending` bedeutet, dass keine Bytes angenommen oder geliefert wurden. Der Aufrufer darf mit anderen wiederkommen.
- Alle Bytes kommen an, einmal und in der richtigen Reihenfolge, mit Puffern jeder Größe.
- `poll_flush` und `poll_shutdown` sind erst fertig, wenn alles Angenommene angekommen ist und die Verbindung geleert
  oder geschlossen wurde.
- Ein Fehler der Verbindung wird nicht verschwiegen.
- Nach dem Ende kommen keine Bytes mehr, und die, die schon im Puffer waren, ändern sich nicht.
- Es gibt keine Panic und keine Endlosschleife: Weder wird die Verbindung immer wieder aufgerufen, noch werden immer
  wieder Bytes geliefert oder gesendet. Das gilt auch für eine Verbindung, die mitten in einer Nachricht endet.

Diese Regeln stammen aus der Dokumentation von
[`AsyncRead`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncRead.html) und
[`AsyncWrite`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncWrite.html).

## Was es gefunden hat

Es wurde an den Wrappern von 13 veröffentlichten Crates ausprobiert. Drei davon verletzen eine Regel, und jeder Fall
wurde ohne diese Bibliothek bestätigt:

| Crate | Was passiert |
|---|---|
| `async-compression` 0.4.56 | `poll_flush` des `ZstdDecoder`, der schreibt, schlägt fehl, wenn es viele Male ohne neue Bytes aufgerufen wird, wie bei einer langsamen Verbindung ([es gibt eine Korrektur](https://github.com/Nullus157/async-compression/pull/539), noch nicht veröffentlicht). Nach `poll_flush` lässt sich noch nicht lesen, was `BzEncoder` geschrieben hat |
| `tokio-netem` 0.1.1 | `SlicedWriter` schreibt und gibt `Pending` zurück. Der nächste Aufruf gibt die Anzahl von vorher zurück: 3, bei einem Puffer von 1 Byte |
| `async-encrypted-stream` 0.2.1 | `poll_shutdown` verliert die letzten Bytes, wenn sie noch warteten |

Die anderen waren `countio`, `peekable`, `tokio-io-timeout`, `async-compat`, `tokio-util`, `hyper-util`,
`tokio-io-rewind`, `lagswitch`, `hashing-reader` und `async-io-throttling`.

## Bevor du es verwendest

- Es ist für Code, der einen Reader oder Writer **implementiert**. Um Code zu testen, der sie benutzt, gibt es
  Verbindungen, die einem Skript folgen: [tokio-test](https://crates.io/crates/tokio-test) und
  [partial-io](https://crates.io/crates/partial-io).
- Einen Handshake kann es nicht durchführen. Prüfe, was danach kommt, mit einem festen Schlüssel.
- Es weiß nicht, ob die Bytes gut verschlüsselt oder komprimiert sind, nur, dass sie zurückkommen.
- Endet dein Reader ohne Fehler, obwohl eine Nachricht unvollständig ist, sagt es dir das nicht.
- Braucht deiner eine Runtime, rufe es innerhalb von `runtime.enter()` auf, mit einer Runtime mit mehr als einem
  Thread. Es kehrt erst zur Runtime zurück, wenn es fertig ist.
- Es baut deinen 486-mal, bei `stream` und `pipe` noch öfter. Dauert das Bauen lange oder wartet er bei jedem Aufruf
  auf einen Timer, ist der Test langsam: Nimm eine niedrigere Kompressionsstufe oder ein hohes Limit.
- Die Traits von `futures` funktionieren mit den
  [Adaptern von tokio-util](https://docs.rs/tokio-util/latest/tokio_util/compat/index.html).
- Für HTTP-Bodys gibt es [bodycheck](https://crates.io/crates/bodycheck) und für die Services von tower
  [readycheck](https://crates.io/crates/readycheck).

Ohne Optimierungen, wie in einem Test, brauchte `reader` 0,02 s, `pipe` 0,06 s und `stream` 0,07 s.

## Wie es getestet wird

- Zu jedem Fehler gibt es einen Reader oder Writer, der ihn macht, und es muss sagen, welche Regel er verletzt.
- Die von tokio müssen bestehen, mit Puffern jeder Größe, und ebenso ein Reader, der in einem anderen Task arbeitet.
- Auch was die Verbindung selbst tut, wird geprüft: wo sie einen Fehler liefert, ihre Stücke und ihre Pausen.

## Minimal unterstützte Rust-Version

Rust 1.88. Es hängt nur von `tokio` ab, mit dem Feature `rt`.

## Mitwirken

Fehlerberichte, Ideen und Pull Requests sind willkommen. Lies zuerst [CONTRIBUTING.md](../CONTRIBUTING.md) und
nutze die [Discussions](https://github.com/fernandodilland/iocheck/discussions) für Fragen.

## Lizenz

[iocheck](https://github.com/fernandodilland/iocheck) wird unter der [MIT-Lizenz](../LICENSE) veröffentlicht.
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
