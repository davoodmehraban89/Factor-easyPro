# ADR-004 — معماری Host/Client و هسته رابطه‌ای تراکنشی

**وضعیت:** توپولوژی Host/Client با تأیید مالک محصول پذیرفته شد؛ انتخاب موتور دیتابیس و جزئیات backend تا پایان Spike در Issue #203 باز است.  
**تاریخ تصمیم:** 2026-12-26  
**مبنای محصول:** Factor-easyPro 2.0.3 / شاخه `main` در SHA `e4f9b020f50ba617db7f4a9f9dd5eadc8fb6f0fa2`  
**Issue اجرایی:** [#203](https://github.com/davoodmehraban89/Factor-easyPro/issues/203)

## 1. تصمیم محصول

Factor-easyPro باید در مقصد نهایی از یک پایگاه داده مرکزی تراکنشی روی رایانه Host پشتیبانی کند و چند Client ویندوزی بتوانند هم‌زمان از طریق LAN به آن متصل شوند. نصب تک‌دستگاهی همان معماری را با نقش هم‌زمان Host و Client اجرا می‌کند. عملیات داخل شبکه محلی نباید به اینترنت وابسته باشد.

این تصمیم، نیازمندی توپولوژی و رفتار استقرار را تثبیت می‌کند؛ **به معنی پیاده‌سازی فعلی چندکاربره نیست**.

## 2. وضعیت پایه و مسئله

نسخه منتشرشده 2.0.3 مبتنی بر Tauri 2، Vite و IndexedDB است. این ساختار برای نصب محلی/آفلاین مناسب است، اما IndexedDB به‌تنهایی مرجع تراکنشی مشترک برای چند Client نیست. کپی‌کردن فایل داده یا همگام‌سازی best-effort میان چند دستگاه برای دفتر مالی، چک، خزانه و موجودی پذیرفته نیست.

بنابراین افزودن یک گزینه شبکه به رابط فعلی، بازکردن پورت دیتابیس یا اشتراک‌گذاری پوشه داده، راه‌حل معماری محسوب نمی‌شود.

## 3. معماری هدف

```
Windows Client A ─┐
Windows Client B ─┼── Private LAN / authenticated API ── Host Service
Host UI (local) ──┘                                      │
                                                        ├── Relational DB
                                                        ├── Audit / Outbox
                                                        └── Encrypted Backup
```

- **Host:** سرویس محلی/ویندوزی مدیریت‌شده، مالک اتصال دیتابیس، migration، backup، health checks و API نسخه‌دار.
- **Client:** برنامه Tauri؛ فقط از API احراز هویت‌شده استفاده می‌کند و هیچ credential دیتابیس یا دسترسی مستقیم به DB ندارد.
- **Single-device:** Host service و UI روی همان دستگاه اجرا می‌شوند؛ مسیر داده و امنیت با حالت LAN یکسان است.
- **LAN:** فقط شبکه خصوصی؛ binding محدود به interface انتخاب‌شده، firewall حداقلی، احراز هویت قوی و TLS برای اتصال‌های شبکه‌ای. بازکردن عمومی اینترنت پیش‌فرض نیست.
- **Offline:** قطع اینترنت نباید عملیات LAN را متوقف کند. قطع Host باید به‌صورت روشن اعلام شود؛ نوشتن آفلاین موازی روی Client و merge خودکار تراکنش‌های مالی در دامنه نسخه اول مجاز نیست.
- **IndexedDB:** صرفاً cache، تنظیمات محلی و draftهای غیرقطعی؛ منبع حقیقت سند قطعی، مانده، گردش انبار، خزانه و چک نیست.

## 4. الزامات هسته داده

1. مدل داده و کد دامنه مستقل از schema، کد و stored procedureهای Holoo باشد.
2. مبلغ با integer ریال یا DECIMAL با scale کنترل‌شده ذخیره شود؛ floating point برای پول ممنوع.
3. هر عملیات مالی یک transaction اتمی شامل سند، ردیف‌ها، اثر انبار/خزانه، audit و idempotency key باشد.
4. شناسه شرکت و دوره مالی در مرز service/repository کنترل شود؛ اتکا به فیلتر UI کافی نیست.
5. posted document immutable باشد؛ اصلاح/ابطال با سند یا رویداد ارجاع‌پذیر و مجوزدار انجام شود.
6. Foreign Key، unique constraints، check constraints و indexها برای invariantهای دامنه تعریف شوند.
7. migrationها نسخه‌دار، قابل تکرار، دارای preflight و rollback/restore plan باشند.
8. backup رمزگذاری‌شده، checksum، retention و restore drill بخشی از قرارداد Host است.
9. Audit log نباید از مسیر عادی برنامه قابل ویرایش یا حذف باشد.
10. API دارای نسخه، احراز هویت، authorization سمت سرور، rate/size limits، correlation ID و idempotency باشد.

## 5. انتخاب فناوری — هنوز باز

گزینه‌های اصلی برای Spike:

- **PostgreSQL:** موتور رابطه‌ای server-grade با مجوز permissive، بدون سقف 10GB مشابه SQL Server Express؛ نیازمند طراحی و بسته‌بندی سرویس و عملیات Windows.
- **SQL Server Express:** یکپارچگی مناسب با محیط Windows و tooling شناخته‌شده؛ محدودیت‌های edition، مجوز، نصب آفلاین و ظرفیت باید با نسخه پشتیبانی‌شده روز انتشار سنجیده شود.

هیچ انتخابی صرفاً بر اساس شباهت به موتور legacy هلو یا سهولت installer انجام نمی‌شود. Issue #203 باید گزینه‌ها را با معیارهای concurrency، تراکنش، عملیات Windows، backup/restore، upgrade، امنیت، لایسنس/توزیع آفلاین، محدودیت ظرفیت، هزینه پشتیبانی و تجربه مشتری مقایسه و تصمیم نهایی را ثبت کند.

SQL Server 2008 R2 نصب‌شده در محیط مرجع هلو فقط منبع legacy برای تحلیل/مهاجرت است و نباید موتور نصب تازه Factor-easyPro شود.

## 6. مرز مهاجرت از IndexedDB

- ابتدا inventory کامل stores، schema version، روابط ضمنی، کلیدهای یکتا و داده‌های وابسته تهیه شود.
- adapter مهاجرت، نسخه مبدأ و مقصد را ثبت و dry-run با تعداد رکورد، جمع مبالغ، مانده اشخاص، موجودی، اسناد و چک تولید کند.
- داده اصلی فقط خوانده شود؛ انتقال در دیتابیس مقصد ایزوله و تازه انجام شود.
- مهاجرت فقط پس از تطبیق گزارش‌ها و تأیید صریح مدیر/حسابدار مستقل commit شود.
- rollback به معنی نگهداری نسخه اصلی و امکان بازگشت سرویس است؛ پاک‌کردن IndexedDB یا جایگزینی خاموش داده ممنوع است.
- migration از نسخه 2.0.3 باید با fixtureهای مصنوعی و backupهای ناشناس‌شده آزمایش شود.

## 7. گیت اثبات پیش از انتشار

- دو Client مستقل هم‌زمان، با آزمون race و idempotency روی یک Host.
- ثبت هم‌زمان فروش/دریافت و اثبات عدم تکرار سند و عدم مغایرت دفتر/انبار/خزانه.
- جداسازی چند شرکت و مجوزهای server-side.
- قطع و وصل شبکه، توقف ناگهانی Host، restart و بازیابی backup.
- نصب تازه Host، اتصال Client دوم، upgrade نسخه قبلی و rollback.
- آزمون کار در LAN بدون اینترنت.
- تست‌های امنیتی API و پایگاه داده و بررسی مستقل مالی.
- Windows VM CI با SHA دقیق؛ سپس پذیرش فیزیکی در محیط مجاز.

## 8. ممنوعیت‌ها و مرزهای ایمنی

- هیچ اتصال نوشتنی، DDL/DML، restore، تغییر مجوز یا trace رفتاری روی Holoo1 عملیاتی انجام نشود.
- کد، SQL، فایل اجرایی، فونت، تصویر یا منابع اختصاصی Holoo وارد محصول نشود.
- هیچ دیتای مشتری یا secret در GitHub، CI یا artifact عمومی قرار نگیرد.
- هیچ migration روی داده کاربران تا پیش از backup/restore drill و پذیرش مستقل انجام نشود.
- هیچ merge به main یا Release با صرف موفقیت build توجیه نمی‌شود.
- تمام توسعه روی GitHub و Runner ابری باشد؛ روی دستگاه Aram فایل یا کد نوشته نشود.

## 9. مسیر اجرا

1. Issue #203: مقایسه فناوری و تصمیم نهایی موتور.
2. طراحی قرارداد schema، API، identity، transaction و backup.
3. PoC مصنوعی Host + دو Client و آزمون هم‌زمانی.
4. بازبینی امنیتی و حسابداری.
5. پیاده‌سازی backend در PRهای کوچک و قابل بازگشت.
6. adapter مهاجرت IndexedDB و ابزار reconciliation.
7. UI integration و Host/Client installer.
8. آزمون کامل Windows، چاپ، backup/restore و upgrade.
9. Release فقط پس از بسته‌شدن گیت‌های پذیرش و اجازه انتشار.

## 10. سوابق و تفسیر

ADR-003 در شاخه‌های آزمایشی قبلی با شماره تکراری پیشنهاد شده بود؛ برای جلوگیری از تعارض با ADR-003 حاکمیت پروژه، این تصمیم با شماره ADR-004 ثبت می‌شود. اسناد قبلی حذف یا بازنویسی نمی‌شوند.

**نتیجه:** توپولوژی Host/Client مصوب است؛ انتخاب موتور، PoC، backend، مهاجرت و installer هنوز انجام‌نشده و تا زمان ارائه شواهد نباید قابلیت موجود معرفی شوند.


## 11. شواهد اولیه انتخاب موتور — 2026-12-26

این ارزیابی، انتخاب نهایی نیست؛ ورودی قابل بازبینی برای Spike در #203 است.

| معیار | PostgreSQL 18.7 | SQL Server 2025 Express |
|---|---|---|
| وضعیت پشتیبانی | شاخه 18 پشتیبانی می‌شود؛ پایان پشتیبانی اعلام‌شده 14 نوامبر 2030 | نسخه جاری SQL Server 2025؛ جزئیات چرخه پشتیبانی باید در قرارداد استقرار تثبیت شود |
| ظرفیت Express/معادل رایگان | سقف 10GB مشابه Express ندارد | حداکثر اندازه دیتابیس رابطه‌ای 50GB |
| منابع edition رایگان | وابسته به پیکربندی و سخت‌افزار Host؛ سقف edition متناظر ندارد | تا 4 هسته CPU و 1,410MB حافظه buffer pool |
| سازگاری با Rust | SQLx درایور PostgreSQL رسمی دارد | SQLx درایور MSSQL را از نسخه 0.7 به بعد حذف کرده؛ نیازمند درایور/لایه دیگر |
| مجوز | PostgreSQL License permissive | Express رایگان، اما شرایط توزیع و رسانه نصب باید جداگانه بررسی شود |
| بسته‌بندی Windows | نیازمند طراحی provisioning، سرویس، ارتقا و backup | ابزارهای Windows و نصب SQL Server آشنا‌تر؛ اما حجم/پیش‌نیاز و سقف منابع باید سنجیده شود |

### جمع‌بندی مهندسی اولیه

برای محصولی که backend آن در Rust/Tauri ساخته می‌شود، **PostgreSQL 18.7 گزینه پیشرو برای PoC است**؛ نه PostgreSQL 19 که در نوامبر 2026 تازه منتشر شده و برای baseline اولیه محصول هنوز سابقه عملیاتی کوتاه‌تری دارد. SQL Server 2025 Express باید در benchmark به‌عنوان گزینه مقایسه باقی بماند، به‌خصوص اگر سازگاری سازمانی/ابزارهای Windows در مشتریان اولویت بالاتری داشته باشد.

این نتیجه هنوز مجوز نصب/بسته‌بندی یا تصمیم قطعی موتور نیست. Spike باید موارد زیر را عملاً اثبات کند:
- نصب silent و offline روی Windows پاک، service recovery و uninstall/upgrade؛
- provisioning امن، password/secret storage و عدم بازکردن پورت DB به LAN؛
- throughput و latency برای workload مصنوعی 10k کالا / 50k فاکتور؛
- دو Client هم‌زمان و contention روی شماره سند/موجودی/تسویه؛
- backup رمزدار، checksum و restore روی Host پاک؛
- حجم نهایی installer، هزینه نگهداری و مسیر patch امنیتی.

### منابع رسمی بررسی‌شده

- PostgreSQL version policy: https://www.postgresql.org/support/versioning/
- PostgreSQL 18 documentation: https://www.postgresql.org/docs/18/
- SQL Server 2025 edition limits: https://learn.microsoft.com/en-us/sql/sql-server/what-s-new-in-sql-server-2025/
- SQLx supported database drivers: https://github.com/launchbadge/sqlx

