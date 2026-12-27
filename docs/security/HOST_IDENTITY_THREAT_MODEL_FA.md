# مدل تهدید هویت و API میزبان — Factor-easyPro

**وضعیت:** پیش‌نویس اجرایی؛ هنوز بازبینی مستقل امنیتی نشده است.  
**Issue:** [#208](https://github.com/davoodmehraban89/Factor-easyPro/issues/208) زیرمجموعه [#203](https://github.com/davoodmehraban89/Factor-easyPro/issues/203).  
**دامنه این PR:** هسته داخلی هویت/نشست/مجوز و ثبت رویداد امنیتی؛ هیچ endpoint جدیدی ایجاد نمی‌شود.

## 1. مرز اعتماد و دارایی‌ها

| جزء | سطح اعتماد | قاعده |
|---|---|---|
| Client ویندوزی | غیرقابل اعتماد | هر فیلد user/company/role، شناسه و مبلغ ورودی باید در Host دوباره اعتبارسنجی شود |
| شبکه LAN | غیرقابل اعتماد | اتصال شبکه‌ای در این مرحله غیرفعال است؛ پیش از فعال‌سازی TLS و enrollment لازم است |
| Host service | مرز اجرای مورد اعتماد | تنها مالک credential دیتابیس و مرجع صدور ActorContext |
| PostgreSQL | داده مرجع | فقط Host مجاز به اتصال است؛ پورت DB برای Client باز نمی‌شود |
| Backup | دارایی حساس | رمزگذاری، checksum، retention و آزمون restore باید پیش از استفاده عملیاتی اثبات شوند |

دارایی‌های محافظت‌شده: password hash، bearer session، عضویت و نقش شرکت، اسناد مالی، موجودی، مانده اشخاص، کلیدهای Host، رویدادهای امنیتی و نسخه‌های پشتیبان.

## 2. مهاجم و سناریوهای تهدید

1. **Brute force / credential stuffing:** تلاش مکرر برای حدس رمز حساب.
2. **User enumeration:** تشخیص وجود نام کاربری از متن خطا یا زمان پاسخ.
3. **Session theft / replay:** سرقت bearer token از Client، log، حافظه یا backup و استفاده مجدد از آن.
4. **Company ID spoofing:** تغییر companyId در URL یا payload برای خواندن/ثبت داده شرکت دیگر.
5. **Privilege escalation:** ارسال role یا permission دلخواه از Client یا تغییر membership بدون مجوز.
6. **Session persistence after password reset:** معتبرماندن نشست‌های قبلی پس از تغییر رمز یا غیرفعال‌شدن کاربر.
7. **Audit tampering:** حذف یا بازنویسی ردپای ورود، تغییر نقش یا تصمیم مجوز.
8. **Database/Host compromise:** دسترسی مستقیم به DB یا حساب Windows دارای دسترسی بیش‌ازحد.
9. **LAN interception / rogue Host:** شنود یا جعل سرویس در شبکه خصوصی.
10. **Lockout denial of service:** قفل‌کردن عمدی حساب قربانی با تلاش ناموفق.
11. **Backup disclosure:** افشای credential یا داده مالی از backup و artifact.
12. **Resource exhaustion:** درخواست حجیم، login پرهزینه Argon2 یا ساخت بی‌رویه رویدادهای audit.

## 3. کنترل‌های پیاده‌سازی‌شده در این شاخه

### Password lifecycle
- ذخیره رمز خام ممنوع است؛ فقط PHC hash با الگوریتم Argon2id نگهداری می‌شود.
- Argon2::default() در نسخه وابستگی 0.5.3 استفاده شده است: Argon2id v=19، پارامترهای پیش‌فرض کتابخانه (m=19456 KiB، t=2، p=1).
- salt شانزده‌بایتی مستقل برای هر hash، تولیدشده با UUID v4 مبتنی بر CSPRNG (حدود 122 بیت entropy).
- سیاست رمز جدید: حداقل 15 و حداکثر 128 نویسه Unicode و حداکثر 1024 بایت UTF-8. رمز هنگام verify trim یا normalize نمی‌شود.
- خطای login برای ناموجود، غیرفعال، قفل‌شده و رمز اشتباه یکسان است.
- پس از 5 تلاش ناموفق متوالی، حساب برای 15 دقیقه قفل می‌شود. پس از پایان lockout شمارنده در تلاش بعدی از نو آغاز می‌شود.

### Session lifecycle
- bearer token با دو UUID v4 مستقل ساخته می‌شود (244 بیت تصادفی مؤثر).
- فقط SHA-256 digest توکن در DB ذخیره می‌شود؛ مقدار خام فقط یک‌بار به فراخواننده برمی‌گردد.
- عمر نشست 15 دقیقه است؛ refresh token هنوز وجود ندارد.
- revoke فقط یک‌طرفه است؛ session حذف یا دوباره فعال نمی‌شود.
- credential_version هنگام تغییر رمز افزایش می‌یابد و نشست‌های قدیمی حتی پیش از انقضا نامعتبر می‌شوند.
- غیرفعال‌شدن کاربر باید با افزایش credential_version انجام شود.

### Authorization and company isolation
- عضویت شرکت و نقش در PostgreSQL نگهداری می‌شود؛ نقش ارسالی Client هیچ اعتباری ندارد.
- permission از join میان membership فعال و جدول ثابت host_role_permissions resolve می‌شود.
- ActorContext فقط پس از اعتبارسنجی نشست، وضعیت کاربر، عضویت شرکت و permission ساخته می‌شود.
- عملیات ایجاد کاربر/تغییر عضویت در توابع داخلی، با کنترل users.manage و ثبت audit در همان transaction انجام می‌شود.
- آخرین مالک فعال شرکت قابل تنزل یا غیرفعال‌سازی نیست.
- نقش‌ها و permission catalogue با migration تغییر می‌کنند، نه از طریق Client.

### Audit
- رویدادهای ورود موفق/ناموفق، رد مجوز، لغو نشست، ایجاد کاربر و تغییر membership ثبت می‌شوند.
- audit eventها دارای request ID و actor/subject در صورت شناخته‌شدن هستند.
- update/delete/truncate جدول audit با trigger رد می‌شود.
- metadata نباید شامل رمز، bearer token، connection string یا payload کامل مالی باشد.

### Exposure boundary
- این PR هیچ route ورود، route مالی یا Client workflow اضافه نمی‌کند.
- Host همچنان loopback-only است؛ TLS/LAN فعال نشده است.
- هیچ credential پیش‌فرض یا کاربر مدیر خودکار ایجاد نمی‌شود.

## 4. نقش‌ها و permissionهای اولیه

| نقش | دامنه |
|---|---|
| owner | تمام permissionها؛ تنها نقش مجاز برای اعطای نقش owner |
| admin | مدیریت کامل عملیاتی شرکت و کاربران، بدون انتقال مالکیت |
| accountant | ثبت/خواندن اسناد خرید و فروش، گزارش، حساب‌ها و گردش خزانه |
| cashier | فروش و دریافت وجه، بدون پرداخت و مدیریت کاربران |
| inventory | مشاهده و ثبت گردش انبار |
| viewer | فقط خواندن گزارش‌ها و داده‌های مجاز |

این جدول یک baseline فنی است؛ ماتریس نهایی باید با مسئول مالی/مالک محصول بازبینی شود. نقش‌ها به‌تنهایی جایگزین کنترل سطح سند، دوره، انبار یا مبلغ نیستند.

## 5. ریسک‌های باقیمانده — مانع فعال‌سازی API

| ریسک | شدت | وضعیت/شرط بستن |
|---|---|---|
| Bootstrap اولین مالک | بحرانی | مسیر یک‌باره local-console، بدون default password، با تحویل امن credential و audit |
| Actor attribution مالی | بحرانی | انتقال ActorContext به purchase/sales/journal/stock/party-ledger و ثبت actor در همان transaction |
| TLS و اعتماد Host در LAN | بحرانی | certificate enrollment/rotation، pinning یا trust bootstrap و firewall scope |
| Rate limit شبکه‌ای | بالا | محدودیت بر اساس IP/device و سقف درخواست، علاوه بر lockout حساب |
| Secret storage | بالا | انتقال DB credential و bootstrap secret به Windows Credential Manager/DPAPI؛ environment variable فقط PoC |
| Session refresh/revocation policy | بالا | rotation، محدودیت نشست‌های هم‌زمان، revoke all و سیاست idle timeout |
| Audit tamper evidence | بالا | زنجیره hash/امضای رویداد یا سازوکار معادل و آزمون restore |
| Authorization review | بالا | مرور ماتریس نقش‌ها و آزمون منفی هر endpoint |
| HTTP hardening | بالا | body size limits، pagination، CORS/origin، request correlation، timeout و error mapping |
| Independent security review | بحرانی | review مستقل threat model، کد، migration و configuration |

## 6. گیت‌های مجاز بعدی

1. تکمیل و آزمون bootstrap محلی مدیر؛ بدون route شبکه‌ای.
2. افزودن ActorContext به تمام فرمان‌های مالی و درج actor در source/journal/stock/audit در یک transaction.
3. بازبینی امنیتی مستقل مدل هویت، lockout، permission matrix و audit.
4. سپس طراحی login/session API و فقط endpointهای read-only اولیه با authorization سمت سرور.
5. بعد از آن، endpointهای فرمان مالی با idempotency، actor attribution و fault-injection.
6. TLS/enrollment و Windows secret storage پیش از هر bind شبکه‌ای.

تا بسته‌شدن گیت‌های 1 تا 3، اضافه‌کردن endpoint جدید، اتصال Client یا فعال‌سازی LAN ممنوع است.

## 7. استانداردهای مرجع برای بازبینی

- OWASP Password Storage Cheat Sheet: https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html
- OWASP Session Management Cheat Sheet: https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html
- OWASP Authorization Cheat Sheet: https://cheatsheetseries.owasp.org/cheatsheets/Authorization_Cheat_Sheet.html
- NIST SP 800-63B: https://pages.nist.gov/800-63-4/sp800-63b.html

**نتیجه:** این شاخه پایه فنی هویت، نشست و RBAC را اضافه می‌کند؛ هنوز backend شبکه‌ای امن، ورود عملیاتی، audit مالی actor-aware یا قابلیت چندکاربره قابل تحویل نیست.
