# Lunarix Launcher 3.0

Окремий лаунчер на **Rust + Tauri 2**, український інтерфейс без npm-залежностей.
Старий Python-лаунчер, його `.exe` та GitHub Releases залишаються без змін.
Ця версія не створює релізів і не оновлює старий `.exe`.

## Збірка у Windows

1. Встановіть [Rust через rustup](https://rustup.rs/) зі стандартним
   `stable-x86_64-pc-windows-msvc`.
2. Встановіть **Visual Studio Build Tools 2022**:
   «Desktop development with C++» та Windows 10/11 SDK.
3. Встановіть **Microsoft Edge WebView2 Runtime**, якщо його немає.
4. У PowerShell, у теці `launcher-rust`:

   ```powershell
   cargo install tauri-cli --version ^2 --locked
   cargo tauri dev
   # або готова збірка:
   cargo tauri build
   ```

Результат:

- виконуваний файл: `target\release\lunarix-launcher.exe`;
- інсталятор NSIS: `target\release\bundle\nsis\`.

Для збірки лише `.exe`, без інсталятора:

```powershell
cargo tauri build --no-bundle
```

Для гри потрібна **Java 21 або новіша, 64-bit**. Кнопки пошуку й перевірки
Java є в налаштуваннях. На Windows x64, якщо сумісної Java немає, лаунчер повідомляє у журналі
і завантажує портативну Temurin 21 у власну теку runtime (як Python-версія).
На інших ОС або при помилці автоматичного встановлення встановіть
[Temurin 21](https://adoptium.net/temurin/releases/?version=21) вручну.

## Обліковий запис і підписка

- Вхід та реєстрація — email/пароль Supabase Auth; за потреби підтвердьте email.
- Відновлення пароля надсилає лист із поверненням на Lunarix Site.
  `SITE_URL` можна перевизначити в середовищі перед запуском.
- Файл сесії містить **тільки refresh token** та `schema: supabase-auth-v1`,
  ніколи пароль, access token або кеш дозволу на запуск.
- Перед **кожним** встановленням/оновленням і запуском Rust заново викликає
  `my_subscription`. Без активної підписки або при помилці перевірки дію
  заблоковано, незалежно від стану кнопок.
- Використано лише наявну публічну конфігурацію Supabase з Python core.
  `service_role` не використовується.

## Файли та сумісність

Налаштування й сесія v3 зберігаються окремо в `lunarix launcher\rust-v3`:
спочатку перевіряється доступна для запису тека в `ProgramFiles`,
далі `ProgramData`, `APPDATA`. На інших ОС — локальна тека даних користувача.
Наявний Python `config.json` можна імпортувати лише читанням; старий файл
налаштувань і стара сесія не перезаписуються.

Типова тека гри — `OneDrive\Desktop\lunarix client`, якщо така стільниця є,
інакше звичайна `Desktop\lunarix client`. Шлях можна змінити в налаштуваннях.
Версії й natives лежать у `versions`, бібліотеки — `libraries`,
ресурси — `assets` **усередині обраної теки гри**.
Це ізолює v3 від спільних бібліотек старого `.minecraft`.

Оновлювач читає `SoSohik/lunarix-client/releases/latest` та raw
`main/manifest.json`, встановлює клієнт, усі файли маніфесту, Fabric API,
Sodium, бібліотеки й assets. Перед заміною завантаження йде в `.part`,
перевіряються наявні розмір/хеші, після чого файл замінюється атомарно.
Скасування не видаляє справні попередні файли. Видаляються тільки відомі
несумісні керовані JAR, не довільні моди користувача.

Не закривайте лаунчер під час гри, якщо потрібен її stdout/stderr у журналі.
Кнопка «Скасувати» стосується встановлення, а не примусового закриття Minecraft.

## Перевірки розробника

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo check
```

Тести офлайн: фікстури JSON, цілісність завантажень, правила бібліотек,
аргументи JVM/гри, успадкування версій, валідація підписки та кеш сесії.
Вони не замінюють перевірку живої авторизації, реальної гри та запуску Windows.

Для Linux-збірки потрібні `libwebkit2gtk-4.1-dev`, `build-essential`, `curl`,
`wget`, `file`, `libxdo-dev`, `libssl-dev`, `librsvg2-dev`,
`libayatana-appindicator3-dev`, `patchelf`, `pkg-config`.
Збірка без інсталятора: `cargo build`.

Кросзбірка тестового Windows `.exe` з Linux:

```sh
rustup target add x86_64-pc-windows-msvc
cargo install cargo-xwin --locked
# потрібні clang, llvm (llvm-ar/llvm-rc) і lld
cargo xwin build --release --target x86_64-pc-windows-msvc
```

Файл: `target/x86_64-pc-windows-msvc/release/lunarix-launcher.exe`.
Він не підписаний; Windows SmartScreen може показати попередження.
Перед публічним релізом обовʼязково перевірте його на справжній Windows.
