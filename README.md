# SnowEffect

Nieve en la terminal con física simulada, en CPU o GPU. Solo para GNU/Linux.

- **Viento** con ráfagas y turbulencia.
- **Acumulación real**: la nieve se amontona donde cae.
- **Ratón**: arrastra para cavar y lanzar la nieve.

## Instalar

Hace falta [Rust](https://rustup.rs).

```sh
cargo install --path .                        # con GPU (Vulkan)
cargo install --path . --no-default-features  # solo CPU
snoweffect
```

## Motores

| Motor | Dónde | Qué simula |
|---|---|---|
| `mpm` | GPU | La nieve como material: se compacta, se endurece y se rompe (MLS-MPM, modelo de [Stomakhin et al. 2013](https://doi.org/10.1145/2461912.2461948)) |
| `drift` | CPU | Copos sobre un manto con ángulo de reposo, avalanchas y erosión por viento |

Por defecto usa `mpm` si hay una GPU con Vulkan, y si no `drift`.

## Uso

```sh
snoweffect --wind 40 --intensity 3   # ventisca
snoweffect --mode drift              # solo CPU
snoweffect --gpu high                # GPU dedicada
snoweffect --style ascii             # sin caracteres Unicode
snoweffect --snapshot 120            # imprime cómo queda tras 2 minutos
```

| Tecla | Acción | Tecla | Acción |
|---|---|---|---|
| `←` `→` | viento | `m` | cambiar de motor |
| `↑` `↓` | cantidad de nieve | `r` | empezar de cero |
| `espacio` | ráfaga | `p` | pausa |
| `h` | barra de estado | `q` `Esc` | salir |

Más opciones con `snoweffect --help`.

## Desarrollo

```sh
cargo test --release
```

Las pruebas de GPU se omiten si no hay Vulkan.

## Licencia

[MIT](LICENSE)
