# llmdo ReproChezu

Reproductor de música de escritorio hecho en **Rust** con `eframe/egui` y `rodio`.

## Funciones
- Abrir archivos de audio (mp3, flac, wav, ogg, m4a, aac)
- Lista de reproducción
- Play / Pause / Stop / Anterior / Siguiente
- Control de volumen
- Barra de progreso

## Requisitos
- Rust estable (instalado con `rustup`)
- Windows: toolchain `x86_64-pc-windows-gnu` (MSYS2/ucrt64) o MSVC Build Tools

## Ejecutar en desarrollo
```bash
cargo run
```

## Compilar
```bash
cargo build --release
```
El binario queda en `target/release/llmdo_reprochezu.exe`.

## Estructura
- `deepseek_rust_20261218_a69ef4.rs` — código fuente principal
- `Cargo.toml` — dependencias y configuración del binario
- `dist/` — binario precompilado (opcional)

## Seguridad / listo para GitHub
- No incluye claves API, tokens ni contraseñas.
- No incluye base de datos ni credenciales.
- `.gitignore` excluye `target/` y `downloads/`.
- Revisa dependencias antes de publicar: `cargo audit` (opcional).

## Licencia
Define una licencia antes de publicar (por ejemplo MIT).
