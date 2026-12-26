# نمونه اولیه سرویس Host — Factor-easyPro

**وضعیت: PoC آزمایشگاهی؛ نه نسخه عملیاتی، نه سرویس LAN و نه جایگزین نسخه 2.0.3.**

## دامنه این PoC

- سرویس مستقل Rust/Axum با PostgreSQL و migration نسخه‌دار؛
- health/live و health/ready؛
- endpoint آزمایشی ثبت سند دفترکل؛
- مبلغ integer ریال، کنترل توازن و سقف ردیف؛
- transaction واحد برای idempotency، شماره سند، سربرگ و ردیف‌ها؛
- کلید idempotency با replay امن و conflict در payload متفاوت؛
- قیدهای دیتابیس برای جداسازی شرکت در رابطه حساب و سند؛
- توکن bearer مشترک صرفاً برای تست یک Host.

## محدودیت امنیتی عمدی

سرویس به‌صورت پیش‌فرض فقط روی `127.0.0.1:8787` گوش می‌دهد و اگر آدرس غیر loopback تنظیم شود، اجرا را متوقف می‌کند. این PoC **هیچ قابلیت LAN ندارد**. توکن مشترک، enrollment کاربر/دستگاه، TLS، مجوز ریزدانه، rate limit، rotation و نگهداری امن secret هنوز طراحی/پیاده‌سازی تولیدی نشده‌اند. برای همین بازکردن پورت روی شبکه یا استفاده با اطلاعات واقعی ممنوع است.

شرکت و کدینگ باید توسط فرآیند provisioning کنترل‌شده در محیط تست ایجاد شوند. API ایجاد شرکت/کاربر در این PoC ارائه نشده است.

## اجرای Host به‌صورت Windows Service (نمونه اولیه)

در نسخه Windows، اجرای پیش‌فرض از طریق Windows Service Control Manager است. برای اجرای دستی و مشاهده خروجی در ترمینال از آرگومان `--console` استفاده کنید.

در آرشیو پیش‌نمایش Host، فایل‌های `install-host-service.ps1` و `uninstall-host-service.ps1` در کنار فایل اجرایی و همین راهنما قرار دارند. این اسکریپت‌ها فقط ثبت و حذف Windows Service را انجام می‌دهند؛ نصب‌کننده محصول نیستند. اسکریپت نصب:
- به PowerShell با دسترسی Administrator نیاز دارد؛
- فایل اجرایی را در Program Files کپی می‌کند؛
- سرویس را با حساب کم‌دسترسی LocalService و حالت Manual ثبت می‌کند؛
- سرویس را عمداً شروع نمی‌کند.

پیش از شروع دستی سرویس باید `FACTOR_HOST_DATABASE_URL` و `FACTOR_HOST_API_TOKEN` در محیطی که سرویس ویندوز به ارث می‌برد تنظیم شده باشند. این PoC هنوز secret store اختصاصی، DPAPI، rotation یا تنظیم امن service-specific environment را پیاده نکرده است؛ بنابراین از secret یا داده واقعی استفاده نکنید. برای حذف سرویس از uninstall script استفاده کنید؛ این اسکریپت دیتابیس و فایل اجرایی را پاک نمی‌کند.

سرویس همچنان فقط روی loopback اجرا می‌شود و هیچ دسترسی LAN ندارد. Windows Service mode در CI کامپایل می‌شود، اما نصب/شروع واقعی SCM روی یک Windows Server/desktop مستقل هنوز آزمون میدانی نشده است.

## اجرا در محیط آزمایش

پیش‌نیاز: Rust stable و PostgreSQL 16 یا 18. خط CI هر دو نسخه اصلی را آزمایش می‌کند و Cargo.lock را تولید و در همان اجرا با حالت `--locked` اعتبارسنجی می‌کند. متغیرهای محیطی:

```powershell
$env:FACTOR_HOST_DATABASE_URL="postgres://postgres:postgres@localhost:5432/factor_host"
$env:FACTOR_HOST_API_TOKEN="replace-with-a-random-secret-at-least-32-bytes"
$env:FACTOR_HOST_BIND="127.0.0.1:8787"
cargo run --manifest-path host-service/Cargo.toml -- --console
```

در اولین اجرا migrationها اعمال می‌شوند. Health:
- `GET http://127.0.0.1:8787/health/live`
- `GET http://127.0.0.1:8787/health/ready`

## تست

```powershell
$env:DATABASE_URL="postgres://postgres:postgres@localhost:5432/factor_host_test"
cargo fmt --manifest-path host-service/Cargo.toml -- --check
cargo test --manifest-path host-service/Cargo.toml
cargo clippy --manifest-path host-service/Cargo.toml --all-targets -- -D warnings
```

تست‌های PostgreSQL از دیتابیس مجزای هر تست با `sqlx::test` استفاده می‌کنند. CI سرویس PostgreSQL موقت می‌سازد. تست‌ها فقط داده مصنوعی تولید می‌کنند.

## قرارداد ثبت سند

`POST /api/v1/companies/{company_id}/journal-entries`

Headers:
- `Authorization: Bearer <FACTOR_HOST_API_TOKEN>`
- `Idempotency-Key: <unique-command-id>`

Body:
```json
{
  "business_date": "2026-12-26",
  "description": "Synthetic opening entry",
  "lines": [
    {"account_id": "UUID", "debit_rial": 100000, "credit_rial": 0},
    {"account_id": "UUID", "debit_rial": 0, "credit_rial": 100000}
  ]
}
```

در این PoC تاریخ API میلادی ISO است؛ قرارداد تاریخ شمسی و نگاشت canonical باید پیش از ادغام UI در لایه domain تثبیت شود.

## گیت بعدی

- race واقعی دو درخواست هم‌زمان با کلیدهای یکسان و متفاوت؛
- fault injection در مرزهای transaction و اثبات rollback؛
- تست بازیابی PostgreSQL از backup؛
- authentication واقعی با هویت کاربر و مجوز شرکت؛
- Windows service lifecycle، secret store، TLS و client enrollment؛
- schema/domain migration و reconciliation از IndexedDB؛
- benchmark داده مصنوعی و اتصال Tauri Client.

تا عبور از این گیت‌ها، سرویس را در معرض شبکه قرار ندهید و برای داده واقعی استفاده نکنید.
