# iocheck

[English](../README.md) · [Español](README.es.md) · **Português** · [Français](README.fr.md) · [Deutsch](README.de.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![crates.io downloads](https://img.shields.io/crates/d/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![docs.rs](https://img.shields.io/docsrs/iocheck?style=social&logo=docsdotrs)](https://docs.rs/iocheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/iocheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/iocheck/actions/workflows/ci.yml)

Verifique em um teste que o seu `AsyncRead` ou `AsyncWrite` cumpre as regras do tokio.

Um wrapper em volta de uma conexão, como um que criptografa, comprime, conta ou limita, pode compilar e
funcionar com uma conexão rápida e, com uma lenta, travar, repetir bytes ou perder os últimos. As regras que
ele não cumpre só estão escritas na documentação.

## Uso

```sh
cargo add --dev iocheck
```

Diga como construir o seu em volta de uma conexão:

```rust
#[test]
fn it_keeps_the_rules() {
    iocheck::writer(|inner| MyWriter::new(inner)).assert();
}
```

Ele constrói 486, cada um com uma conexão que faz pausas, aceita os bytes em pedaços ou falha, e diz qual
regra não é cumprida e quando:

```text
it does not keep the rules:
- PendingWithData: poll_write returned Pending, so it did not take bytes, but the connection received
  10 bytes, and it had taken only 1 (after 1 byte, with an input of 100 bytes, with pauses)
```

(“`poll_write` devolveu `Pending`, ou seja, não aceitou bytes, mas a conexão recebeu 10, e ele só tinha
aceitado 1”)

| O que você tem | Função |
|---|---|
| Um reader ou um writer que dá os mesmos bytes | `reader`, `writer` |
| Os dois no mesmo tipo | `stream`, que também lê em uma tarefa enquanto outra escreve |
| Um writer que muda os bytes, e o reader que os recupera | `pipe` |
| Só o writer | `writer_with`, com uma função que decodifica o que foi escrito |
| Só o reader, ou um que não envolve uma conexão | `reader_with`, com uma entrada e o que ele precisa dar |

```rust
iocheck::pipe(|inner| Encrypt::new(inner, KEY), |inner| Decrypt::new(inner, KEY)).assert();
```

Para ver o que ele encontrou sem entrar em pânico, use `errors()` em vez de `assert()`. Há um exemplo completo
em [masked.rs](../examples/masked.rs).

## O que ele verifica

- Depois de `Pending`, o seu tipo guarda o waker da última chamada, e é esse que é acordado.
- `Pending` significa que ele não aceitou nem deu nenhum byte. Quem chama pode voltar com outros.
- Todos os bytes chegam, uma vez e em ordem, com buffers de qualquer tamanho.
- `poll_flush` e `poll_shutdown` só terminam quando tudo o que foi aceito já chegou, e o flush ou o
  encerramento da conexão foi feito.
- Um erro da conexão não é escondido.
- Depois do fim não há mais bytes, e os que já estavam no buffer não mudam.
- Ele não entra em pânico, e termina: não fica chamando a conexão, dando ou enviando bytes sem parar. O mesmo
  vale para uma conexão que acaba no meio de uma mensagem.

Essas regras vêm da documentação do [`AsyncRead`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncRead.html)
e do [`AsyncWrite`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncWrite.html).

## O que ele encontrou

Foi testado com os wrappers de 13 crates publicados. Três deles não cumprem uma regra, e cada caso foi
confirmado sem este crate:

| Crate | O que acontece |
|---|---|
| `async-compression` 0.4.56 | O `poll_flush` do `ZstdDecoder` que escreve falha se for chamado muitas vezes sem bytes novos, como com uma conexão lenta ([há uma correção](https://github.com/Nullus157/async-compression/pull/539), publicada na 0.4.57). Depois do `poll_flush`, o que o `BzEncoder` escreveu ainda não pode ser lido |
| `tokio-netem` 0.1.1 | O `SlicedWriter` escreve e devolve `Pending`. A chamada seguinte devolve a contagem anterior: 3, para um buffer de 1 byte |
| `async-encrypted-stream` 0.2.1 | O `poll_shutdown` perde os últimos bytes se eles estavam esperando |

Os outros foram `countio`, `peekable`, `tokio-io-timeout`, `async-compat`, `tokio-util`, `hyper-util`,
`tokio-io-rewind`, `lagswitch`, `hashing-reader` e `async-io-throttling`.

## Antes de usar

- É para código que **implementa** um reader ou um writer. Para testar código que os usa, há conexões que
  seguem um roteiro: [tokio-test](https://crates.io/crates/tokio-test) e
  [partial-io](https://crates.io/crates/partial-io).
- Ele não consegue fazer um handshake. Verifique o que vem depois dele, com uma chave fixa.
- Ele não sabe se os bytes são bem criptografados ou comprimidos, só que eles voltam.
- Se o seu reader termina sem erro quando uma mensagem não está completa, ele não avisa.
- Se o seu precisa de um runtime, chame este crate dentro de `runtime.enter()`, com um runtime de mais de uma
  thread. Ele não devolve o controle ao runtime até terminar.
- Ele constrói o seu 486 vezes, e com `stream` e `pipe`, mais. Se o seu demora para ser construído, ou espera
  um temporizador em cada chamada, o teste fica lento: use um nível de compressão mais baixo, ou um limite
  alto.
- Os traits do `futures` funcionam com os
  [adaptadores do tokio-util](https://docs.rs/tokio-util/latest/tokio_util/compat/index.html).
- Para os corpos do HTTP existe o [bodycheck](https://crates.io/crates/bodycheck) e, para os serviços do
  tower, o [readycheck](https://crates.io/crates/readycheck).

Sem otimizações, como em um teste, `reader` levou 0,02 s, `pipe` 0,06 s e `stream` 0,07 s.

## Como é testado

- Há um reader ou um writer com cada erro, e este crate precisa dizer qual regra ele não cumpre.
- Os do tokio precisam passar, com buffers de qualquer tamanho, e também um reader que trabalha em outra
  tarefa.
- O que a própria conexão faz também é verificado: onde ela falha, os seus pedaços e as suas pausas.

## Versão mínima de Rust suportada

Rust 1.88. Ele só depende do `tokio`, com a feature `rt`.

## Como contribuir

Relatos de bugs, ideias e pull requests são bem-vindos. Leia primeiro o
[CONTRIBUTING.md](../CONTRIBUTING.md) e use as
[Discussions](https://github.com/fernandodilland/iocheck/discussions) para perguntas.

## Licença

O [iocheck](https://github.com/fernandodilland/iocheck) é distribuído sob a [licença MIT](../LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
