# قرارداد State Machine خالص چک دریافتی

**وضعیت:** Draft / Domain-only؛ زیرمجموعه Issue #214 و وابسته به رزرو چک در PR #215.

## دامنه

این سند فقط ترتیب مجاز رویدادهای چرخه چک را تعریف می‌کند. هیچ جدول، Migration، HTTP route، سند حسابداری، تغییر مانده، آزادسازی رزرو یا اتصال به Host service در این slice اضافه نمی‌شود. هدف، تثبیت قرارداد دامنه و آزمون‌پذیر کردن آن پیش از هر اثر مالی است.

## وضعیت‌ها

- `Received`: وضعیت آغازین؛ رزرو چک ثبت شده است.
- `Deposited`: چک به بانک/مسیر وصول ارائه شده است.
- `Cleared`: وصول نهایی تأیید شده؛ terminal.
- `Bounced`: بانک عدم پرداخت/برگشت را اعلام کرده؛ terminal.

## انتقال‌های مجاز

```text
Received --Deposit--> Deposited
Deposited --Clear----> Cleared
Deposited --Bounce---> Bounced
```

تمام انتقال‌های دیگر نامعتبرند، از جمله:
- `Received -> Cleared` و `Received -> Bounced` (پرش از مرحله ارائه به بانک)
- تکرار `Deposit`، `Clear` یا `Bounce`
- هر انتقال از `Cleared` یا `Bounced`
- بازگشت از `Deposited` به `Received`

در این قرارداد مسیر مستقیمی از `Received` به `Bounced` تعریف نشده است؛ اگر رویه واقعی بانک/کسب‌وکار چنین حالتی را لازم بداند، باید با تصمیم مالی مستند و آزمون جداگانه اضافه شود.

## مدل رویداد

- وضعیت فعلی از دنباله رویدادهای append-only به‌صورت deterministic محاسبه می‌شود؛ رویداد قبلی بازنویسی یا حذف نمی‌شود.
- تابع دامنه pure است: ورودی state/event، خروجی state یا خطای typed؛ بدون I/O و بدون تغییر state بیرونی.
- `Received` وضعیت اولیه است و دنباله خالی همین وضعیت را برمی‌گرداند.
- توالی نامعتبر باید با خطای مشخص رد شود؛ هیچ state جدیدی تولید نمی‌شود.

## عدم‌هدف‌ها و گیت‌های مالی

- این slice به‌تنهایی مجوز ثبت سند وصول، برگشت، هزینه بانکی، انتقال حساب، آزادسازی رزرو یا reversal نیست.
- قرارداد تراکنشی رویدادها، actor/permission، company scope، idempotency، دوره مالی باز، audit append-only، قفل هم‌زمانی و rollback باید در مرحله بعد طراحی و آزمون شوند.
- در وضعیت `Bounced`، آزادسازی دقیق همان allocation و اثر مالی متناظر هنوز پیاده‌سازی نمی‌شود؛ نباید مانده مطالبات یا `treasury_source_totals` با این تابع pure تغییر کند.
- endorsement، outgoing cheque، replacement، cancellation after clear و legal enforcement خارج از دامنه‌اند.

## معیار پذیرش

1. فقط سه انتقال رسم‌شده موفق باشند.
2. پرش مرحله، تکرار رویداد و هر انتقال از وضعیت terminal رد شود.
3. replay دنباله رویدادها deterministic باشد.
4. هیچ SQL، Migration، journal posting، HTTP route یا side effect وارد ماژول نشود.
5. آزمون‌های Host و Clippy روی PostgreSQL 16/18 سبز باشند.

**مراجع:** Issue #214 و `docs/superpowers/specs/2026-12-30-incoming-cheque-reservations.md`.
