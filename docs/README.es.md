# iocheck

[English](../README.md) · **Español** · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![crates.io downloads](https://img.shields.io/crates/d/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![docs.rs](https://img.shields.io/docsrs/iocheck?style=social&logo=docsdotrs)](https://docs.rs/iocheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/iocheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/iocheck/actions/workflows/ci.yml)

Comprueba en una prueba que tu `AsyncRead` o `AsyncWrite` cumple las reglas de tokio.

Un envoltorio de una conexión, como uno que cifra, comprime, cuenta o limita, puede compilar y funcionar con
una conexión rápida, y con una lenta colgarse, repetir bytes o perder los últimos. Las reglas que no cumple
solo están escritas en la documentación.

## Cómo se usa

```sh
cargo add --dev iocheck
```

Di cómo se hace el tuyo alrededor de una conexión:

```rust
#[test]
fn it_keeps_the_rules() {
    iocheck::writer(|inner| MyWriter::new(inner)).assert();
}
```

Construye 486, cada uno con una conexión que hace pausas, toma los bytes en pedazos o falla, y dice qué regla
no se cumple y cuándo:

```text
it does not keep the rules:
- PendingWithData: poll_write returned Pending, so it did not take bytes, but the connection received
  10 bytes, and it had taken only 1 (after 1 byte, with an input of 100 bytes, with pauses)
```

(«`poll_write` devolvió `Pending`, o sea que no tomó bytes, pero la conexión recibió 10, y solo había tomado
1»)

| Lo que tienes | Función |
|---|---|
| Un lector o un escritor que da los mismos bytes | `reader`, `writer` |
| Los dos en el mismo tipo | `stream`, que además lee en una tarea mientras otra escribe |
| Un escritor que cambia los bytes y el lector que los devuelve | `pipe` |
| Solo el escritor | `writer_with`, con una función que decodifica lo que se escribió |
| Solo el lector, o uno que no envuelve una conexión | `reader_with`, con una entrada y lo que debe dar |

```rust
iocheck::pipe(|inner| Encrypt::new(inner, KEY), |inner| Decrypt::new(inner, KEY)).assert();
```

Para ver lo que encontró sin fallar, usa `errors()` en lugar de `assert()`. Hay un ejemplo completo en
[masked.rs](../examples/masked.rs).

## Qué revisa

- Después de `Pending`, guarda el despertador de la última llamada, y ese es el que avisa.
- `Pending` quiere decir que no tomó ni dio bytes. Quien llama puede volver con otros.
- Llegan todos los bytes, una vez y en orden, con búferes de cualquier tamaño.
- `poll_flush` y `poll_shutdown` terminan solo cuando ya llegaron todos los bytes que se tomaron, y la conexión
  se vació o se cerró.
- Un error de la conexión no se esconde.
- Después del final no hay más bytes, y los que ya estaban en el búfer no cambian.
- No entra en pánico, y termina: no llama a la conexión, ni da o manda bytes, una y otra vez. Tampoco si la
  conexión acaba a la mitad de un mensaje.

Salen de la documentación de
[`AsyncRead`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncRead.html) y
[`AsyncWrite`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncWrite.html).

## Qué encontró

Se probó con los envoltorios de 13 crates publicadas. Tres no cumplen una regla, y cada caso se confirmó sin
esta librería:

| Crate | Qué pasa |
|---|---|
| `async-compression` 0.4.56 | `poll_flush` del `ZstdDecoder` que escribe falla si se llama muchas veces sin bytes nuevos, como con una conexión lenta ([ya hay un arreglo](https://github.com/Nullus157/async-compression/pull/539), publicado en la 0.4.57). Después de `poll_flush`, lo que escribió `BzEncoder` todavía no se puede leer |
| `tokio-netem` 0.1.1 | `SlicedWriter` escribe y devuelve `Pending`. La siguiente llamada devuelve la cuenta de antes: 3, para un búfer de 1 byte |
| `async-encrypted-stream` 0.2.1 | `poll_shutdown` pierde los últimos bytes si estaban en espera |

Las otras fueron `countio`, `peekable`, `tokio-io-timeout`, `async-compat`, `tokio-util`, `hyper-util`,
`tokio-io-rewind`, `lagswitch`, `hashing-reader` y `async-io-throttling`.

## Antes de usarla

- Es para el código que **implementa** un lector o un escritor. Para probar el que los usa hay conexiones que
  siguen un guion: [tokio-test](https://crates.io/crates/tokio-test) y [partial-io](https://crates.io/crates/partial-io).
- No puede hacer un saludo inicial. Revisa lo que viene después, con una llave fija.
- No sabe si los bytes se cifraron o comprimieron bien, solo que regresan.
- Si tu lector termina sin error cuando un mensaje no está completo, no lo dice.
- Si el tuyo necesita un runtime, llámala dentro de `runtime.enter()`, con un runtime de más de un hilo. No
  regresa al runtime hasta que termina.
- Construye el tuyo 486 veces, y `stream` y `pipe` más. Si tarda en construirse, o espera a un temporizador
  en cada llamada, la prueba es lenta: usa un nivel de compresión menor, o un límite alto.
- Los traits de `futures` funcionan con los
  [adaptadores de tokio-util](https://docs.rs/tokio-util/latest/tokio_util/compat/index.html).
- Para los cuerpos de HTTP está [bodycheck](https://crates.io/crates/bodycheck), y para los servicios de
  tower, [readycheck](https://crates.io/crates/readycheck).

Sin optimizar, como en una prueba, `reader` tardó 0.02 s, `pipe` 0.06 s y `stream` 0.07 s.

## Cómo se prueba

- Hay un lector o un escritor con cada error, y tiene que decir qué regla es.
- Los de tokio tienen que pasar, con búferes de cualquier tamaño, y también un lector que trabaja en otra
  tarea.
- También se revisa lo que hace la conexión misma: dónde falla, sus pedazos y sus pausas.

## Versión mínima de Rust

Rust 1.88. Solo depende de `tokio`, con la opción `rt`.

## Cómo contribuir

Los reportes de errores, las ideas y los pull requests son bienvenidos. Primero lee
[CONTRIBUTING.md](../CONTRIBUTING.md), y usa
[Discussions](https://github.com/fernandodilland/iocheck/discussions) para las preguntas.

## Licencia

[iocheck](https://github.com/fernandodilland/iocheck) se publica bajo la [licencia MIT](../LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
