# قرارداد Draft برای Event Store و آزادسازی رزرو در برگشت چک

**وضعیت:** Draft برای بازبینی مالی/امنیتی؛ این سند مجوز Migration، posting یا اتصال HTTP نیست. وابسته به Issue #214 و PRهای Draft #215–#219.

## ۱. وضعیت فعلی

- رزرو چک و تخصیص به فاکتور، ظرفیت مطالبات را در `treasury_source_totals.cheque_reserved_rial` نگه می‌دارد.
- allocation به Snapshot تاریخی حساب دریافتنی فاکتور متصل است؛ mapping جاری نباید تاریخچه را عوض کند.
- state machine خالص در `host-service/src/cheque_lifecycle.rs` فقط انتقال‌های `Received -> Deposited -> Cleared|Bounced` را تعریف می‌کند.
- Keyring نسخه‌دار برای fingerprintهای موجود fail-closed است.
- هنوز event persistence، release رزرو در bounce، journal clearing یا endpoint چرخه چک وجود ندارد.

## ۲. قرارداد پیشنهادی Event Store

یک جدول append-only برای رویدادهای چرخه چک لازم است. نام/DDL نهایی تا بازبینی مستقل باز است؛ ستون‌های منطقی پیشنهادی:

- `company_id`, `cheque_id`, `event_id`, `sequence_no`
- `event_type`, `from_state`, `to_state` (هر دو state غیرتهی)
- `command_id`, `request_hash`
- `actor_user_id`, `business_date`, `created_at`
- فقط metadata غیرحساس؛ هیچ tuple خام بانک/شعبه/سریال/حساب یا secret Keyring در event payload ذخیره نشود.

قیود الزامی:
- FK مرکب به رزرو همان شرکت؛ `UNIQUE(company_id, cheque_id, sequence_no)`.
- `UNIQUE(company_id, command_id)` برای idempotency.
- ترتیب رویدادها با `sequence_no` یکتا و افزایشی؛ state از fold رویدادهای append-only مشتق شود.
- trigger یا privilege guard برای منع UPDATE/DELETE رویدادها.
- وضعیت اولیه `Received` از header رزروِ sealed و audit رویداد `treasury.cheque_reserved` به‌دست می‌آید؛ event log این slice فقط transitionهای بعدی (`deposited`, `cleared`, `bounced`) را ثبت می‌کند. بنابراین `state_after([]) = Received` و backfill رویداد اولیه لازم نیست.
- هر event و audit متناظر باید در یک transaction commit شوند.

## ۳. قرارداد پیشنهادی Deposit و Bounce

### Deposit

- فقط از `Received` به `Deposited`.
- رویداد append-only و audit در یک transaction.
- تا تعیین مدل حسابداری، هیچ تغییر journal یا settlement projection به‌صورت ضمنی انجام نشود.

### Bounce

- فقط از `Deposited` به `Bounced`؛ state machine انتقال‌های پرشی و تکراری را رد می‌کند.
- release باید دقیقاً برابر allocationهای اصلی همان cheque باشد؛ partial release یا مبلغ آزادسازی دستی ممنوع.
- جزئیات release در جدول append-only جداگانه (پیشنهاد نام: `incoming_cheque_reservation_releases`) با `company_id`, `cheque_id`, `source_ledger_id`, `release_event_id`, `amount_rial`, `created_at` ثبت شود؛ FK مرکب به allocation اصلی و `UNIQUE(company_id, cheque_id, source_ledger_id)` مانع release تکراری است.
- `amount_rial` هر release باید دقیقاً برابر allocation اصلی همان source باشد؛ partial release یا مبلغ دستی ممنوع.
- درج event، درج release detail، کاهش `cheque_reserved_rial` و audit باید در **یک transaction** انجام شوند.
- در مدل reservation-only فعلی، bounce پیش از clear، `settled_rial` و `cheque_cleared_rial` را تغییر نمی‌دهد و journal جدید نمی‌سازد؛ این فرض باید توسط مسئول مالی تأیید شود.
- اگر cheque قبلاً `Cleared` شده باشد، این state machine bounce را نمی‌پذیرد. برگشت پس از clear یک reversal workflow جداگانه با سند اصلاحی است و در این PR طراحی/اجرا نمی‌شود.

## ۴. قرارداد transaction، idempotency و concurrency

1. مجوز actor و company scope در transaction بررسی شود.
2. `command_id` و `request_hash` بررسی شوند: replay با hash یکسان همان receipt قبلی را برگرداند؛ همان ID با payload متفاوت conflict باشد.
3. ردیف رزرو با `FOR UPDATE` قفل شود.
4. allocationها و ردیف‌های `treasury_source_totals` با ترتیب قطعی `source_ledger_id` قفل شوند تا با cash settlement deadlock ایجاد نشود.
5. state از event log مشتق و با تابع pure انتقال اعتبارسنجی شود.
6. event، release detail، projection و audit در همان transaction نوشته شوند.
7. هر خطا در audit، release یا projection باید کل transaction را rollback کند؛ هیچ partial write مجاز نیست.
8. رقابت هم‌زمان cash settlement، cheque reservation، duplicate bounce و replay باید آزمون شود.

## ۵. Clearing و اثر حسابداری — تصمیم باز

تابع pure اجازه `Deposited -> Cleared` را می‌دهد، اما **ثبت رویداد Cleared بدون سند حسابداری اتمیک مجاز نیست**. قبل از پیاده‌سازی باید مسئول مالی تعیین و تأیید کند:
- آیا دریافت چک تا زمان clear کاملاً non-posting می‌ماند یا حساب «چک‌های دریافتنی/در جریان وصول» لازم است؟
- کدام bank/liquidity account در زمان clear انتخاب و snapshot می‌شود؟
- بدهکار/بستانکار دقیق، تاریخ ارزش، دوره مالی باز، کارمزد بانکی و شناسه سند چیست؟
- به‌روزرسانی `settled_rial`، `cheque_reserved_rial` و `cheque_cleared_rial` دقیقاً چگونه و در همان transaction انجام می‌شود؟
- bounce پس از clear خارج از state machine فعلی است و به reversal سند نیاز دارد.

هیچ حساب یا journal line در این سند به‌عنوان تصمیم نهایی فرض نشده است.

## ۶. Restore و reconciliation

پس از restore دیتابیس باید:
- sequence و state هر cheque از event log بازسازی شود؛
- هر allocation دقیقاً یک‌بار در projection رزرو/آزاد/clear شده باشد؛
- release detail با allocation اصلی برابر باشد؛
- audit و command idempotency با eventها reconcile شوند؛
- Keyring مستقل از DB بازیابی و تمام key_versionها موجود باشند.
این reconciliation هنوز پیاده‌سازی یا در CI اثبات نشده است.

## ۷. گیت‌های الزامی پیش از Migration یا posting

1. گزارش Deep Research مرجع به مخزن/Project پیوند شود؛ در حال حاضر artifact مستقل آن پیدا نشده است.
2. مسئول مالی مدل non-posting تا clear، release در bounce، حساب بانکی و journal lines را کتبی تأیید کند.
3. مسئول امنیت Keyring loader، secret-store backup/recovery، retention و incident response را بازبینی کند.
4. قرارداد migration، backfill، rollback، concurrency و restore با آزمون مصنوعی review شود.
5. فقط پس از این گیت‌ها، Migration جدید (بدون بازنویسی Migration تأییدشده) و کد transaction در PR اجرایی جداگانه ساخته شود.

**مرجع:** Issue #214، specهای incoming cheque و lifecycle state machine، PRهای Draft #215–#219 و Playbook.
