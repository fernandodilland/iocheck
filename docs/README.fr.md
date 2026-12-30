# iocheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · **Français** · [Deutsch](README.de.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![crates.io downloads](https://img.shields.io/crates/d/iocheck?style=social&logo=rust)](https://crates.io/crates/iocheck)
[![docs.rs](https://img.shields.io/docsrs/iocheck?style=social&logo=docsdotrs)](https://docs.rs/iocheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/iocheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/iocheck/actions/workflows/ci.yml)

Vérifiez dans un test que votre `AsyncRead` ou `AsyncWrite` respecte les règles de tokio.

Un wrapper autour d'une connexion, qui par exemple chiffre, compresse, compte ou limite, peut compiler et
fonctionner avec une connexion rapide, puis se bloquer, répéter des octets ou perdre les derniers avec une
connexion lente. Les règles qu'il enfreint ne sont écrites que dans la documentation.

## Utilisation

```sh
cargo add --dev iocheck
```

Dites-lui comment construire le vôtre autour d'une connexion :

```rust
#[test]
fn it_keeps_the_rules() {
    iocheck::writer(|inner| MyWriter::new(inner)).assert();
}
```

Il en construit 486, chacun avec une connexion qui fait des pauses, prend les octets par morceaux ou échoue,
et il dit quelle règle est enfreinte et quand :

```text
it does not keep the rules:
- PendingWithData: poll_write returned Pending, so it did not take bytes, but the connection received
  10 bytes, and it had taken only 1 (after 1 byte, with an input of 100 bytes, with pauses)
```

(« `poll_write` a renvoyé `Pending`, il n'a donc pris aucun octet, mais la connexion en a reçu 10, alors qu'il
n'en avait pris qu'un »)

| Ce que vous avez | Fonction |
|---|---|
| Un reader ou un writer qui donne les mêmes octets | `reader`, `writer` |
| Les deux dans le même type | `stream`, qui lit aussi dans une tâche pendant qu'une autre écrit |
| Un writer qui transforme les octets, et le reader qui les restitue | `pipe` |
| Seulement le writer | `writer_with`, avec une fonction qui décode ce qui a été écrit |
| Seulement le reader, ou un reader qui n'enveloppe pas de connexion | `reader_with`, avec une entrée et ce qu'il doit donner |

```rust
iocheck::pipe(|inner| Encrypt::new(inner, KEY), |inner| Decrypt::new(inner, KEY)).assert();
```

Pour voir ce qu'il a trouvé sans paniquer, utilisez `errors()` au lieu de `assert()`. Il y a un exemple
complet dans [masked.rs](../examples/masked.rs).

## Ce qu'il vérifie

- Après `Pending`, votre type garde le waker du dernier appel, et c'est celui-là qui est réveillé.
- `Pending` veut dire qu'il n'a pris ni donné aucun octet. L'appelant peut revenir avec d'autres.
- Tous les octets arrivent, une seule fois et dans l'ordre, avec des tampons de n'importe quelle taille.
- `poll_flush` et `poll_shutdown` ne se terminent que lorsque tout ce qui a été pris est arrivé, et que la
  connexion a été vidée ou fermée.
- Une erreur de la connexion n'est pas cachée.
- Après la fin, il n'y a plus d'octets, et ceux qui étaient déjà dans le tampon ne changent pas.
- Il ne panique pas, et il se termine : il n'appelle pas la connexion en boucle, et ne donne ni n'envoie
  d'octets en boucle. Même chose si la connexion s'arrête au milieu d'un message.

Ces règles viennent de la documentation
d'[`AsyncRead`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncRead.html) et
d'[`AsyncWrite`](https://docs.rs/tokio/latest/tokio/io/trait.AsyncWrite.html).

## Ce qu'il a trouvé

Il a été essayé sur les wrappers de 13 crates publiés. Trois d'entre eux enfreignent une règle, et chaque cas
a été confirmé sans ce crate :

| Crate | Ce qui se passe |
|---|---|
| `async-compression` 0.4.56 | `poll_flush` du `ZstdDecoder` qui écrit échoue s'il est appelé de nombreuses fois sans nouveaux octets, comme avec une connexion lente ([il y a une correction](https://github.com/Nullus157/async-compression/pull/539), publiée dans la 0.4.57). Après `poll_flush`, ce que `BzEncoder` a écrit ne peut pas encore être lu |
| `tokio-netem` 0.1.1 | `SlicedWriter` écrit et renvoie `Pending`. L'appel suivant renvoie le compte précédent : 3, pour un tampon de 1 octet |
| `async-encrypted-stream` 0.2.1 | `poll_shutdown` perd les derniers octets s'ils étaient en attente |

Les autres étaient `countio`, `peekable`, `tokio-io-timeout`, `async-compat`, `tokio-util`, `hyper-util`,
`tokio-io-rewind`, `lagswitch`, `hashing-reader` et `async-io-throttling`.

## Avant de l'utiliser

- Il est fait pour le code qui **implémente** un reader ou un writer. Pour tester du code qui les utilise, il
  existe des connexions qui suivent un script : [tokio-test](https://crates.io/crates/tokio-test) et
  [partial-io](https://crates.io/crates/partial-io).
- Il ne peut pas faire de handshake. Vérifiez ce qui vient après, avec une clé fixe.
- Il ne sait pas si les octets sont bien chiffrés ou compressés, seulement qu'ils reviennent.
- Si votre reader se termine sans erreur quand un message est incomplet, il ne vous le dit pas.
- Si le vôtre a besoin d'un runtime, appelez ce crate dans `runtime.enter()`, avec un runtime de plus d'un
  thread. Il ne rend pas la main au runtime avant d'avoir fini.
- Il construit le vôtre 486 fois, et davantage avec `stream` et `pipe`. Si le vôtre est long à construire, ou
  attend un minuteur à chaque appel, le test est lent : utilisez un niveau de compression plus bas, ou une
  limite élevée.
- Les traits de `futures` fonctionnent avec les
  [adaptateurs de tokio-util](https://docs.rs/tokio-util/latest/tokio_util/compat/index.html).
- Pour les corps HTTP, il y a [bodycheck](https://crates.io/crates/bodycheck), et pour les services de tower,
  [readycheck](https://crates.io/crates/readycheck).

Sans optimisations, comme dans un test, `reader` a mis 0,02 s, `pipe` 0,06 s et `stream` 0,07 s.

## Comment il est testé

- Il y a un reader ou un writer pour chaque erreur, et ce crate doit dire quelle règle il enfreint.
- Ceux de tokio doivent réussir, avec des tampons de n'importe quelle taille, de même qu'un reader qui
  travaille dans une autre tâche.
- Ce que fait la connexion elle-même est aussi vérifié : où elle échoue, ses morceaux et ses pauses.

## Version minimale de Rust prise en charge

Rust 1.88. Il ne dépend que de `tokio`, avec la fonctionnalité `rt`.

## Contribuer

Les signalements de bugs, les idées et les pull requests sont les bienvenus. Lisez d'abord
[CONTRIBUTING.md](../CONTRIBUTING.md), et utilisez les
[Discussions](https://github.com/fernandodilland/iocheck/discussions) pour vos questions.

## Licence

[iocheck](https://github.com/fernandodilland/iocheck) est distribué sous la [licence MIT](../LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
