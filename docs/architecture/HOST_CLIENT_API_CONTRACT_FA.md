# قرارداد اولیه API برای Host/Client — Factor-easyPro

**وضعیت:** پیش‌نویس فنی برای Spike در [Issue #203](https://github.com/davoodmehraban89/Factor-easyPro/issues/203)؛ هنوز API اجرایی نیست.  
**تاریخ:** 2026-12-26  
**مبنای معماری:** [ADR-004](../adr/ADR-004-host-client-relational-core-fa.md)

## 1. اصول قرارداد

- Base path نسخه‌دار: `/api/v1`.
- Client فقط به Host API وصل می‌شود؛ اتصال مستقیم به DB ممنوع.
- تمام عملیات مالی نیازمند احراز هویت، مجوز سمت سرور، شرکت و دوره فعال هستند.
- هر فرمان تغییردهنده مالی باید `Idempotency-Key` یکتا داشته باشد.
- تمام timestampها UTC/ISO-8601 و تمام تاریخ‌های تجاری به‌صورت تاریخ شمسیِ صریح به‌علاوه تاریخ میلادی canonical ذخیره می‌شوند؛ تبدیل فقط در لایه domain انجام می‌شود.
- مبالغ به integer ریال در JSON منتقل می‌شوند؛ مقدار اعشاری یا رشته فرمت‌شده برای مبلغ ورودی پذیرفته نیست.
- پاسخ‌ها شامل `requestId` هستند؛ اطلاعات حساس، stack trace، SQL و credential به Client بازگردانده نمی‌شود.

## 2. گروه endpointهای لازم

| Method | Path | کارکرد | سطح اثر |
|---|---|---|---|
| GET | `/health/live` | زنده‌بودن سرویس | فقط health |
| GET | `/health/ready` | آمادگی DB و migration | فقط health |
| POST | `/auth/sessions` | ورود و ایجاد session | امنیتی |
| DELETE | `/auth/sessions/current` | خروج | امنیتی |
| GET | `/companies` | شرکت‌های مجاز کاربر | خواندن |
| GET | `/companies/{companyId}/periods` | دوره‌های مجاز | خواندن |
| GET | `/companies/{companyId}/accounts` | کدینگ حساب‌ها | خواندن |
| POST | `/companies/{companyId}/contacts` | ایجاد شخص | داده پایه |
| POST | `/companies/{companyId}/items` | ایجاد کالا/خدمت | داده پایه |
| POST | `/companies/{companyId}/sales-invoices/drafts` | ایجاد پیش‌نویس فروش | غیرقطعی |
| POST | `/companies/{companyId}/sales-invoices/{id}/post` | قطعی‌کردن فروش | مالی/انبار |
| POST | `/companies/{companyId}/purchase-invoices/{id}/post` | قطعی‌کردن خرید | مالی/انبار |
| POST | `/companies/{companyId}/returns` | برگشت ارجاع‌شده | مالی/انبار |
| POST | `/companies/{companyId}/treasury/receipts` | دریافت وجه | مالی |
| POST | `/companies/{companyId}/treasury/payments` | پرداخت وجه | مالی |
| GET | `/companies/{companyId}/ledger/trial-balance` | تراز آزمایشی | گزارش |
| GET | `/companies/{companyId}/inventory/kardex` | کاردکس | گزارش |
| POST | `/companies/{companyId}/backups` | درخواست backup | مدیریتی |
| POST | `/companies/{companyId}/restore-preflights` | اعتبارسنجی backup | مدیریتی، بدون commit |

نام‌ها و payloadها در PoC باید با سرویس‌های موجود تطبیق داده شوند؛ این جدول فعلاً دامنه و سطح اثر را مشخص می‌کند.

## 3. قرارداد فرمان مالی

نمونه مفهومی درخواست:

```json
{
  "companyId": "company-uuid",
  "fiscalPeriodId": "period-uuid",
  "businessDate": "1405/09/05",
  "currency": "IRR",
  "lines": [
    {
      "itemId": "item-uuid",
      "warehouseId": "warehouse-uuid",
      "quantityMilli": 1000,
      "unitPriceRial": 1250000
    }
  ]
}
```

Header اجباری:
- `Authorization: Bearer <short-lived-token>`
- `Idempotency-Key: <client-generated-uuid>`
- `X-Request-ID: <uuid>` (در صورت نبود، Host ایجاد می‌کند)

Host باید در یک transaction:
1. session، نقش، شرکت و دوره را اعتبارسنجی کند؛
2. بازبودن دوره و قواعد سند را بررسی کند؛
3. قفل/کنترل هم‌زمانی لازم برای شماره‌گذاری و موجودی را اعمال کند؛
4. سند و ردیف‌ها را ایجاد کند؛
5. journal و journal lines متوازن را ایجاد کند؛
6. stock movements و treasury settlements وابسته را ثبت کند؛
7. audit event و idempotency receipt را ذخیره کند؛
8. همه را با هم commit کند یا در هر خطا rollback کامل انجام دهد.

هیچ مرحله‌ای نباید پس از commit به شکل best-effort خارج از transaction انجام شود، مگر اینکه از outbox پایدار و پردازش idempotent استفاده شود.

## 4. قواعد هم‌زمانی و تکرار

- دو Client که هم‌زمان یک `Idempotency-Key` و payload یکسان ارسال می‌کنند باید یک نتیجه قطعی مشترک دریافت کنند؛ payload متفاوت با همان key باید conflict بدهد.
- شماره سند از sequence/allocator سمت Host و داخل transaction صادر شود؛ شماره‌گذاری در UI ممنوع.
- موجودی قابل فروش باید با قفل/نسخه‌گذاری و سیاست منفی‌شدن کنترل شود؛ خواندن موجودی در Client تضمین رزرو نیست.
- unique constraint و transaction isolation باید invariant را enforce کنند؛ قفل صرفاً در حافظه process کافی نیست.
- درخواست پس از timeout ممکن است در Host commit شده باشد؛ Client باید با همان idempotency key نتیجه را بازیابی کند و فرمان جدید نسازد.

## 5. قالب خطا

```json
{
  "error": {
    "code": "FISCAL_PERIOD_CLOSED",
    "message": "دوره مالی بسته است.",
    "fieldErrors": [],
    "retryable": false
  },
  "requestId": "request-uuid"
}
```

کدهای حداقل: `UNAUTHENTICATED`, `FORBIDDEN`, `COMPANY_SCOPE_MISMATCH`, `FISCAL_PERIOD_CLOSED`, `IDEMPOTENCY_CONFLICT`, `INSUFFICIENT_STOCK`, `DOCUMENT_ALREADY_POSTED`, `CONCURRENCY_CONFLICT`, `BACKUP_INVALID`, `HOST_NOT_READY`.

## 6. امنیت و استقرار

- DB فقط روی loopback در Host یا socket محلی listen می‌کند؛ Clientها به API Host وصل می‌شوند نه پورت DB.
- API شبکه‌ای فقط روی interface خصوصی انتخاب‌شده bind شود؛ firewall rule محدود به subnet مجاز.
- TLS برای LAN؛ certificate pinning یا trust bootstrap امن باید در PoC طراحی شود.
- توکن کوتاه‌عمر، refresh کنترل‌شده، قفل نشست و لغو نشست؛ ذخیره credential در IndexedDB ممنوع.
- Host service با حساب Windows کم‌اختیار اجرا شود؛ دسترسی پوشه داده و backup محدود باشد.
- migration schema قبل از ready شدن API اجرا و نسخه schema بررسی شود؛ نسخه ناسازگار fail closed.
- logها فاقد رمز، token، اطلاعات کامل مالی و داده شخصی غیرضروری باشند.

## 7. آزمون‌های الزامی PoC

1. دو Client هم‌زمان، یک کالا و موجودی محدود: هیچ فروش بیش از موجودی یا موجودی منفی ناخواسته ثبت نشود.
2. دو Client با شماره‌گذاری هم‌زمان: شماره تکراری صادر نشود.
3. retry پس از timeout: با همان idempotency key فقط یک سند ثبت شود.
4. تزریق خطا بعد از هر مرحله مالی: هیچ سند نیمه‌کاره، stock-only یا treasury-only باقی نماند.
5. شرکت A و B: token مجاز A نتواند داده B را بخواند یا تغییر دهد.
6. قطع LAN و restart Host: داده commitشده باقی بماند؛ عملیات نامعلوم با idempotency قابل بازیابی باشد.
7. backup/restore: تعداد رکوردها، جمع بدهکار/بستانکار، موجودی، مانده اشخاص و وضعیت چک تطبیق کند.
8. LAN بدون اینترنت: login و عملیات مجاز محلی کار کنند.

## 8. تصمیم‌های باز

- پروتکل نهایی و framework سرور (Rust/Tauri sidecar یا Windows service مستقل).
- موتور و نسخه دقیق DB.
- مدل identity محلی/دامنه، onboarding Client و بازیابی مدیر.
- استراتژی certificate enrollment و rotation.
- مرز outbox برای عملیات غیرهم‌زمان.
- محدودیت‌های عددی API، pagination و سقف درخواست.
- سیاست آفلاین Client؛ پیش‌فرض: بدون ثبت سند قطعی آفلاین روی Client.

**قاعده:** تا اجرای PoC و review امنیتی/مالی، این قرارداد فقط design input است و نباید به‌عنوان قابلیت ساخته‌شده معرفی شود.
