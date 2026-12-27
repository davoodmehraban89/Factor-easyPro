# نقشه تطبیق دامنه فعلی Factor-easyPro با Host رابطه‌ای

**وضعیت:** سند طراحی اجرایی؛ مبنای فاز بعد از PoC دفترکل. این سند به‌معنی پیاده‌سازی جدول‌ها یا endpointهای ذکرشده نیست.
**مبنای بررسی:** شاخه `main` نسخه 2.0.3، `StorageService.js` با IndexedDB version 7، `AccountingService.js`، `RetailPostingService.js`، `InvoiceController.js`، `RetailFinanceCore.mjs`، `AccountingCore.mjs` و `AuditService.js`.
**وابستگی معماری:** ADR-004 و `HOST_CLIENT_API_CONTRACT_FA.md` در PR معماری #204.
**Spike موجود:** PR #205، Host/Axum/PostgreSQL فقط برای ثبت آزمایشی سند دفترکل.

## 1. نتیجه بررسی وضعیت فعلی

نسخه 2.0.3 صرفاً یک CRUD ساده روی IndexedDB نیست. بخشی از قواعد مالی و تجاری آن در سرویس‌های دامنه‌ای پیاده‌سازی شده و باید در انتقال به Host حفظ شوند. انتقال مستقیم ساختار object storeها به جدول SQL، بدون حفظ transaction boundaryها و invariantها، قابل قبول نیست.

مهم‌ترین منابع دامنه:

- `InvoiceController`: ساخت پیش‌نویس/فاکتور، محاسبه ردیف، تخفیف، مالیات، شماره و کنترل ویرایش سند قطعی.
- `RetailPostingService.issueInvoice`: ثبت قطعی فاکتور، کنترل مرجوعی، موجودی، بهای تمام‌شده، سند دفترکل، تسویه اولیه و اصلاحات؛ همه در یک تراکنش چندجدولی.
- `RetailPostingService.recordCash / transferCash`: دریافت، پرداخت، انتقال بین صندوق/بانک، تسویه جزئی و کنترل مانده خالص مرجوعی.
- `RetailPostingService.postExpense / postCheque / changeChequeStatus`: هزینه/درآمد، چک و گردش وضعیت آن.
- `RetailPostingService.transferStock / finalizeStocktake`: انتقال بین انبارها و انبارگردانی با کنترل تغییر موجودی در زمان شمارش.
- `AccountingService` و `AccountingCore.mjs`: کدینگ چهارسطحی، دوره مالی شمسی، اسناد پیش‌نویس/قطعی، تراز آزمایشی، بستن دوره و سند معکوس.
- `AuditService` و `AuditChain.js`: رویداد append-only با زنجیره hash، شناسه فرمان یکتا، actor و correlation.
- `CompanyService` و `DataScope`: جداسازی داده‌ها در سطح شرکت در نسخه فعلی؛ در Host این کنترل باید سمت سرور و با عضویت کاربر enforce شود.

## 2. نقشه object store به مدل رابطه‌ای مقصد

| IndexedDB فعلی | مدل رابطه‌ای پیشنهادی | نکته مهاجرت/دامنه |
|---|---|---|
| companies | companies | شناسه legacy حفظ و به UUID مقصد map شود |
| users | users, credentials, sessions | hash/salt/credential هرگز در export عمومی یا log قرار نگیرد |
| contacts | contacts | شرکت‌محور؛ نام و اطلاعات تماس از snapshot فاکتور جدا نشود |
| products | products | کالا و خدمت؛ `trackInventory` تعیین‌کننده گردش انبار است |
| units, categories | units, product_categories | روابط parent و واحد کالا حفظ شود |
| account_chart | accounts | کد، نام، ماهیت، سطح، والد، active و postable الزامی‌اند |
| fiscal_periods | fiscal_periods | تاریخ شروع/پایان شمسی و بازه canonical؛ overlap ممنوع |
| invoices | invoices | نوع، شماره، تاریخ، طرف‌حساب، پیش‌فاکتور/قطعی، وضعیت تسویه و ارجاع مرجوعی |
| invoice_items | invoice_lines | snapshot نام/واحد/مقدار/قیمت/تخفیف در زمان صدور حفظ شود |
| stock_movements | stock_movements | گردش append-only و مرجع به سند مبدأ |
| inventory_balances | inventory_balances | کلید یکتا (شرکت، انبار، کالا)، row lock/version برای رقابت |
| warehouses | warehouses | شرکت‌محور؛ انبار پیش‌فرض و وضعیت فعال |
| treasury | treasury_accounts + treasury_transactions | store فعلی دو مفهوم «حساب» و «تراکنش» را در یک store نگه می‌دارد؛ در SQL باید جدا شود |
| settlements | settlements | اتصال تسویه جزئی به فاکتور و تراکنش خزانه |
| expenses | expenses | اثر هزینه/درآمد و سند دفترکل در یک فرمان |
| cheques | cheques + cheque_events | وضعیت‌های چک با eventهای غیرقابل بازنویسی و اسناد متناظر |
| journal_entries, journal_lines | journal_entries, journal_lines | دوره، وضعیت، منشأ، revision، actor و correction reference اضافه شود |
| stocktakes, stocktake_lines | stocktakes, stocktake_lines | snapshot موجودی زمان شروع و تأیید مدیر حفظ شود |
| account_mappings | account_mappings | نگاشت حساب عملیاتی به کدینگ شرکت |
| audit_events | audit_events | زنجیره append-only و قابل راستی‌آزمایی |
| document_corrections | document_corrections | اصلاح/مرجوعی/بازپرداخت ارجاعی؛ حذف یا بازنویسی ممنوع |
| settings, logs, transactions | company_settings, application_logs, legacy_transactions | هر کلید باید پس از بررسی مصرف‌کننده تعیین تکلیف شود؛ انتقال کور ممنوع |

### شناسه‌ها و سازگاری

شناسه‌های IndexedDB معمولاً رشته‌های دارای پیشوند مانند `inv_`، `prod_` و `jn_` هستند؛ شناسه‌های UUID در PoC به‌تنهایی جایگزین سازگار این‌ها نیستند. برای هر موجودیت مقصد، `legacy_source` و `legacy_id` یا جدول نگاشت مهاجرت با قید یکتای (source, company, legacy_id) لازم است. ارجاعات بین اسناد پس از نگاشت باید با FK واقعی مقصد بازسازی شوند.

## 3. قواعد عددی که نباید تغییر کنند

1. **پول:** integer ریال و کنترل `Number.isSafeInteger` در نسخه فعلی؛ در PostgreSQL از `BIGINT` برای مبالغ تک‌فیلد و `NUMERIC` در محاسبات جمعی/میانی که امکان عبور از BIGINT دارند استفاده شود. ورودی اعشاری یا floating point ممنوع.
2. **مقدار کالا:** `QTY_SCALE = 1000`؛ مقدار با دقت سه رقم اعشار به `quantity_units BIGINT` تبدیل شود. مقدارهای خارج از این scale رد شوند.
3. **بهای تمام‌شده:** ارزش موجودی به ریال integer نگهداری می‌شود. خروج کالا با میانگین موزون موجودی محاسبه و گردکردن integer انجام می‌شود؛ خروج آخرین مقدار، باقیمانده ارزش را کامل مصرف می‌کند.
4. **تخفیف کلی:** تخصیص تناسبی با محاسبه integer/BigInt و روش largest remainder؛ مجموع تخفیف تخصیص‌یافته باید دقیقاً با تخفیف سربرگ برابر باشد.
5. **مالیات:** از مقادیر snapshot شده سند و نرخ ثبت‌شده محاسبه شود؛ نرخ یا فرمول تاریخی در بازخوانی سند نباید از تنظیمات امروز بازسازی شود.
6. **تاریخ:** تاریخ تجاری فعلی شمسی `YYYY/MM/DD` است. PoC فعلی Host تاریخ Gregorian می‌پذیرد و برای اتصال Client کافی نیست. قرارداد نهایی باید تاریخ شمسی معتبر را بپذیرد، canonical Gregorian را در همان transaction محاسبه/ذخیره کند و leap-year را با الگوریتم آزموده‌شده `Jalali` اعتبارسنجی کند.

## 4. فرمان‌های دامنه و مرز transaction

هر ردیف زیر باید یک فرمان سمت Host باشد؛ Client حق ندارد چند endpoint مستقل را به‌عنوان یک عملیات مالی اتمیک به هم متصل کند.

| فرمان | داده‌های اتمیک در یک transaction | کنترل‌های بحرانی |
|---|---|---|
| `invoice.issue` | invoice, invoice_lines, journal, journal_lines, stock_movements, inventory_balances, initial settlement/treasury, audit, idempotency | شماره نوع سند، دوره باز، موجودی، مالیات/تخفیف، مرجوعی ارجاعی، طرف‌حساب |
| `treasury.settle` | treasury_transaction, settlement, invoice balance, journal, audit, idempotency | مبلغ از مانده خالص بیشتر نشود؛ جهت دریافت/پرداخت با نوع سند سازگار باشد |
| `treasury.transfer` | دو سمت صندوق/بانک، سند دفترکل، audit و idempotency | حساب مبدأ و مقصد متفاوت و فعال؛ هر دو متعلق به شرکت |
| `expense.post` | expense, treasury_transaction, journal, audit, idempotency | حساب عملیاتی معتبر، دوره باز و عدم ثبت تکراری |
| `cheque.create/status-change` | cheque event, cheque state projection, journal, treasury (در صورت تحقق), correction/audit | وضعیت مجاز، حساب بانکی معتبر، مجوز و تأیید صریح برای سناریوهای حساس |
| `inventory.transfer` | خروج انبار مبدأ، ورود انبار مقصد، دو stock movement و audit | موجودی کافی؛ بهای تمام‌شده منتقل‌شده در دو سمت برابر |
| `stocktake.finalize` | موجودی جدید، movements، journal تعدیل، وضعیت جلسه و audit | snapshot با مانده فعلی تطبیق کند؛ فقط مدیر تأیید کند |

## 5. Invariantهای مالی و تجاری

- اسناد قطعی، سطرهای دفترکل و گردش‌های انبار/خزانه immutable هستند؛ اصلاح فقط با سند ارجاعی/معکوس.
- سند قطعی باید حداقل دو ردیف و جمع بدهکار=بستانکار داشته باشد؛ قید DB نیز این شرط را enforce کند.
- حساب گروهی/والد یا غیرفعال قابل ثبت نیست؛ سطح، ماهیت و والد حساب باید سازگار باشند.
- سند باید در دوره مالی باز و در بازه شمسی همان دوره باشد؛ دوره‌های هم‌پوشان ممنوع.
- موجودی در سطح شرکت+انبار+کالا با قفل ردیف/کنترل optimistic version به‌روزرسانی شود؛ قفل در حافظه یک process کافی نیست.
- مرجوعی فروش/خرید باید به فاکتور قطعی اولیه و همان طرف‌حساب وصل شود؛ مجموع مبلغ و مقدار مرجوعی از سند اولیه عبور نکند.
- ثبت مرجوعی کالا با استرداد وجه یکی نیست؛ refund/recovery خزانه فرمان مستقل با دلیل و تأیید صریح است.
- تسویه جزئی به سند و تراکنش خزانه وصل شود؛ مانده خالص پس از مرجوعی‌ها مبنای سقف دریافت/پرداخت است.
- زنجیره audit باید actor، زمان UTC، تاریخ تجاری شمسی، command key، correlation ID، chain index، previous hash و event hash داشته باشد؛ نوشتن audit خارج از transaction کسب‌وکار ممنوع.
- هر فرمان مالی idempotent است؛ timeout از دید Client به‌معنی شکست قطعی نیست و retry باید همان key را استفاده کند.

## 6. شکاف‌های PoC فعلی Host

PoC در PR #205 فقط یک endpoint عمومی ثبت journal دارد. پیش از هر اتصال UI، این موارد باید در schema و API تکمیل شوند:

- `fiscal_periods`، تاریخ شمسی، کنترل دوره و وضعیت draft/posted؛
- hierarchy و semantics کامل `accounts` (level/type/parent/active/postable)؛
- users, credentials, sessions, company_memberships و authorization واقعی؛
- contacts, products, units, categories, warehouses؛
- invoices/lines، treasury accounts/transactions، settlements، expenses، cheques؛
- stock movements، inventory balances، stocktakes و قفل/نسخه موجودی؛
- audit hash chain، document corrections و backup encryption/restore policy؛
- نگاشت شناسه‌های IndexedDB و ابزار dry-run/reconciliation؛
- قرارداد تاریخ شمسی و APIهای pagination/filter/read model.

شماره‌گذار فعلی PoC یک sequence عمومی برای شرکت دارد؛ شماره فاکتور نسخه فعلی بر اساس نوع سند و تنظیمات numbering mode کنترل می‌شود. در مدل مقصد باید sequenceها بر اساس (company, document_type, fiscal_period یا numbering scope مصوب) تفکیک شوند؛ نباید sequence دفترکل را بدون بررسی به شماره فاکتور تعمیم داد.

## 7. ترتیب پیاده‌سازی پیشنهادی

1. **Schema foundation:** companies/memberships, fiscal_periods, account hierarchy, contacts/products/units/categories/warehouses, legacy ID mapping.
2. **Read-only parity:** APIهای خواندن کدینگ، دوره، اشخاص، کالا، انبار، مانده و گزارش؛ مقایسه خروجی با IndexedDB.
3. **Ledger hardening:** تاریخ شمسی، دوره، شماره‌گذارهای مجزا، audit chain، actor/authorization و correction references.
4. **Commercial posting:** ابتدا خرید/فروش و اثر هم‌زمان دفترکل/انبار؛ سپس مرجوعی و کنترل سقف مبلغ/مقدار.
5. **Treasury:** دریافت، پرداخت، تسویه جزئی، انتقال، هزینه/درآمد و چک.
6. **Concurrency/fault injection:** رقابت دو Client روی آخرین موجودی، شماره فاکتور، مانده تسویه و وضعیت چک؛ شکست تزریقی بعد از هر write باید rollback کامل بدهد.
7. **Migration:** export نسخه‌دار از IndexedDB، dry-run، گزارش تعداد/جمع مالی/مانده/موجودی/چک، approval و restore drill.
8. **Client integration:** repository/API adapter، cache صرفاً خواندنی و draft محلی؛ عملیات قطعی فقط از Host.
9. **Installer:** Host + Client یکپارچه، provisioning DB، secret protection، firewall/TLS، upgrade/rollback و service lifecycle.

## 8. گیت پذیرش این فاز

- fixture مصنوعی نسخه 2.0.3 با فروش، خرید، مرجوعی، دریافت/پرداخت جزئی، چک، انتقال انبار و انبارگردانی.
- اجرای همان سناریوها روی IndexedDB فعلی و Host مقصد؛ خروجی دفترکل، موجودی، مانده طرف‌حساب و وضعیت اسناد باید دقیقاً تطبیق کند.
- آزمون race و fault injection روی دو Client مستقل؛ هیچ مانده منفی یا سند نیمه‌کاره مجاز نیست.
- گزارش reconciliation قابل ذخیره و بازبینی؛ هیچ داده مبدأ حذف یا بازنویسی نشود.
- CI Windows نصب/ارتقا/حذف Host و Client را روی VM پاک آزمایش کند.
- تا قبل از پذیرش این گیت‌ها، PoC فقط آزمایشگاهی است و روی داده واقعی یا شبکه LAN اجرا نمی‌شود.


## 9. پیاده‌سازی انجام‌شده پس از نقشه تطبیق

در Migrationهای `0001` تا `0007` بخشی از foundation رابطه‌ای ایجاد شده است. این فهرست فقط schema و آزمون را نشان می‌دهد و به‌معنی تکمیل API، عملیات تجاری یا مهاجرت داده نیست.

| موجودیت/کنترل | وضعیت در شاخه Host |
|---|---|
| شرکت و sequence آزمایشی دفترکل | پیاده‌سازی شده |
| کدینگ حساب با parent، level، active و postable | foundation پیاده‌سازی شده؛ مدل نهایی ماهیت و گروه‌بندی هنوز کامل نیست |
| دوره مالی با بازه Gregorian و closed | foundation پیاده‌سازی شده؛ تاریخ شمسی و مدیریت دوره هنوز کامل نیست |
| الزام دوره باز هنگام درج سند دفترکل | trigger و کنترل transaction پیاده‌سازی شده |
| اشخاص/طرف‌حساب‌ها | جدول foundation اضافه شده؛ API و اعتبارسنجی ایرانی باقی است |
| واحدها و گروه کالا | جدول foundation اضافه شده؛ API باقی است |
| کالا/خدمت با قیمت، شناسه و track_inventory | جدول foundation اضافه شده؛ API باقی است |
| انبارها و انبار پیش‌فرض | جدول و قید یکتایی foundation اضافه شده؛ API باقی است |
| نگاشت شناسه legacy به UUID | جدول نگاشت foundation اضافه شده؛ ابزار import/reconciliation باقی است |
| مانده موجودی | جدول projection اضافه شده؛ فرمان امن update و concurrency protocol باقی است |
| گردش انبار | جدول append-only و کنترل عدم گردش خدمت اضافه شده؛ فرمان‌های ورود/خروج/انتقال باقی است |

Migration `0007_commercial_master_data.sql` قیدهای شرکت‌محور، شناسه/بارکد غیرخالی یکتا در محدوده شرکت، فقط یک انبار پیش‌فرض، جلوگیری از چرخه در گروه کالا، append-only بودن stock movement و ممنوعیت تغییر نوع کالا پس از اولین گردش را اضافه می‌کند.

آزمون‌های `commercial_foundation.rs` شامل جداسازی شرکت، ارجاع کالا به واحد/گروه شرکت دیگر، یکتایی کد و بارکد، یکتایی انبار پیش‌فرض، جلوگیری از گردش برای خدمت، append-only بودن گردش و جلوگیری از تغییر نوع کالا پس از گردش هستند. این آزمون‌ها تا زمان موفقیت CI تأییدشده محسوب نمی‌شوند.

**محدودیت مهم:** در این مرحله هنوز هیچ endpoint برای contact/product/warehouse/inventory اضافه نشده و هیچ داده‌ای از IndexedDB وارد PostgreSQL نشده است. جدول موجودی نیز هنوز به stock movement متصل نشده؛ تا زمان اضافه‌شدن فرمان transactional موجودی، نباید برای عملیات واقعی استفاده شود.


## 10. فرمان تراکنشی موجودی — پیاده‌سازی اولیه در Host

در Migration `0008_inventory_transactional_ledger.sql` و ماژول `src/inventory.rs` یک فرمان داخلی تراکنشی برای ورود/خروج موجودی اضافه شده است:

- قفل ردیف انبار و کالا برای جلوگیری از تغییر هم‌زمان وضعیت آن‌ها؛
- ایجاد امن projection مانده با `INSERT ... ON CONFLICT DO NOTHING` و سپس `SELECT ... FOR UPDATE` روی کلید شرکت/انبار/کالا؛
- محاسبه بهای خروج با همان تابع میانگین موزون integer در `domain.rs`؛
- به‌روزرسانی مانده و درج stock movement در یک transaction؛
- rollback صریح در صورت خطا؛
- الزام تاریخ گردش در دوره مالی باز؛
- deferred constraint trigger برای تطبیق جمع گردش‌های immutable با `inventory_balances` در لحظه commit؛
- جلوگیری از حذف projection و الزام افزایش version در هر update.

آزمون‌های `inventory_transactions.rs` سناریوهای میانگین موزون، رقابت دو خروج برای موجودی محدود، fault injection بعد از به‌روزرسانی مانده، ممنوعیت گردش خدمت و ممنوعیت گردش در دوره بسته را پوشش می‌دهند.

**مرز فعلی:** این فرمان هنوز endpoint عمومی ندارد، به فاکتور خرید/فروش یا سند دفترکل وصل نیست و idempotency مستقل command-level برای فراخوانی تجاری ندارد. بنابراین صرفاً foundation داخلی آزموده‌شونده است و برای ثبت واقعی خرید/فروش آماده نیست.


## 11. فروش اعتباری و دفتر تفصیلی اشخاص — پیاده‌سازی آزمایشگاهی

در شاخه `feat/issue-203-sales-party-subledger` و PR آزمایشی #207، دامنه فروش اعتباری و دفتر تفصیلی طرف‌حساب به Host افزوده شده است. این وضعیت از سطح طراحی صرف عبور کرده، اما هنوز به معنی اتصال UI، مهاجرت داده واقعی یا آمادگی تولید نیست.

### پیاده‌سازی شده

| دامنه | وضعیت | مرز/قید مهم |
|---|---|---|
| دفتر تفصیلی اشخاص | جدول append-only و view مانده مشتری/تأمین‌کننده | رویداد به سند مبدأ، طرف‌حساب، تاریخ و سند دفترکل متصل است |
| خرید تک‌سطری قدیمی | ثبت بستانکاری تأمین‌کننده | snapshot حساب موجودی و پرداختنی از journal و تطبیق دقیق دو سطر سند |
| خرید چندسطری | ثبت بستانکاری تأمین‌کننده برابر جمع فاکتور | کنترل source، journal و immutable snapshot |
| سابقه خرید | backfill خریدهای قبلی در migration | ابهام در journal مبدأ به‌جای حذف/نادیده‌گرفتن داده، migration را متوقف می‌کند |
| فروش اعتباری | فرمان اتمیک فروش، سند دفترکل، خروج موجودی و بدهکارکردن مشتری | همه در یک transaction؛ شکست دیرهنگام باید همه آثار را rollback کند |
| مالیات فروش | snapshot قانون مؤثر به تاریخ تجاری برای هر سطر | نرخ از tax rule سمت Host resolve می‌شود؛ fixtureهای آزمون قانونی نیستند |
| بهای تمام‌شده فروش | خروج بر اساس میانگین موزون و snapshot بهای هر سطر | جمع COGS با سطرها، گردش انبار و سند حسابداری تطبیق می‌شود |
| حساب‌های فروش | نگاشت نقش و snapshot غیرقابل‌تغییر | حساب درآمد کالا و خدمت می‌تواند مشترک باشد؛ نقش‌های ناسازگار نمی‌توانند یک حساب داشته باشند |
| شماره فاکتور فروش | sequence مستقل شرکت با کنترل monotonic | فعلاً sequence ساده شرکت‌محور است؛ شماره‌گذاری شمسی/دوره‌ای و modeهای نسخه Client هنوز متصل نیست |
| idempotency | hash درخواست و retry هم‌کلید | payload متفاوت با همان شناسه رد می‌شود |
| کنترل DB | triggerهای master-data، snapshot، source reconciliation و deferred constraint | کنترل‌های DB مکمل اعتبارسنجی Host هستند، نه جایگزین authorization |

### آزمون‌های اضافه‌شده

- فروش ترکیبی کالا/خدمت با تخفیف کلی و دو tax rule مصنوعی؛ تطبیق دقیق درآمد، مالیات، دریافتنی و COGS.
- retry هم‌زمان با یک شناسه؛ فقط یک فاکتور، سند، گردش موجودی و رویداد تفصیلی.
- نگاشت مشترک درآمد کالا/خدمت و تطبیق تجمیعی حساب.
- رد payload متفاوت، تغییر snapshot و عقب‌بردن sequence.
- رد فروش بین‌شرکتی، موجودی ناکافی و دوره/حساب نامعتبر.
- fault injection برای مقصد اشتباه درآمد، بهای اشتباه گردش، مقدار اشتباه گردش، و حذف رویداد تفصیلی مشتری؛ در هر حالت کل transaction باید rollback شود.
- شکست دیرهنگام درج دفتر تفصیلی و تطبیق مانده موجودی پس از rollback.

گیت متمرکز `host-tax-quality.yml` برای PostgreSQL 16 و 18، full Host suite، backup/restore و Clippy را اجرا می‌کند. نتیجه هر SHA باید جداگانه بررسی شود؛ نتیجه یک اجرای قبلی، commitهای بعدی را تأیید نمی‌کند.

### محدودیت‌های باقی‌مانده

1. endpointهای عمومی CRUD/read برای مشتری، کالا، انبار، فاکتور و مانده تفصیلی هنوز ایجاد نشده‌اند.
2. تسویه دریافتنی/پرداختنی، دریافت/پرداخت خزانه، پرداخت جزئی، refund و credit note هنوز به این دفتر تفصیلی متصل نیستند.
3. کد مالیاتی محصول/خدمت و طبقه‌بندی حقوقی ایرانی هنوز طراحی و تأیید نشده است؛ کد مالیاتی فرمان فعلی صرفاً ورودی دامنه داخلی است و rule مؤثر سمت Host resolve می‌شود.
4. تاریخ شمسی، تقویم مالی و شماره‌گذاری بر اساس نوع سند/سال مالی هنوز با قرارداد Client تطبیق داده نشده‌اند.
5. authorization واقعی، عضویت کاربر در شرکت، actor، audit hash chain و correlation هنوز کامل نیستند.
6. ابزار import نسخه‌دار از IndexedDB، dry-run، گزارش reconciliation و restore واقعی داده‌های Client هنوز انجام نشده است.
7. این شاخه به‌صورت stacked draft روی PR #206 است؛ هیچ Merge یا Release انجام نشده و استفاده با داده عملیاتی/شبکه LAN مجاز تلقی نمی‌شود.

**نتیجه:** Host اکنون یک مسیر آزمایشگاهی خرید/فروش اعتباری با دفتر تفصیلی و تطبیق منبع دارد. گام بعدی باید read API و تسویه/خزانه باشد؛ اتصال Client یا مهاجرت واقعی قبل از تکمیل authorization، تقویم شمسی، audit و reconciliation ممنوع می‌ماند.
