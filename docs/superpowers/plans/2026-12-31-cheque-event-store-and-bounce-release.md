# برنامه گیت Event Store و Bounce Release چک

> **Execution:** branch `docs/issue-214-cheque-event-store-contract`; Draft only, stacked on #219.

**Goal:** تبدیل نیازهای append-only event persistence و آزادسازی اتمیک allocation در bounce به قرارداد قابل بازبینی، بدون حدس‌زدن journal lines یا اجرای Migration قبل از تصمیم مالی.

**Spec:** `docs/superpowers/specs/2026-12-31-cheque-event-store-and-bounce-release.md`.

## Constraints

- Documentation/design only؛ هیچ migration، SQL، endpoint، posting یا تغییر projection در این PR.
- هیچ account mapping یا journal line بدون تأیید مالی فرض نشود.
- فقط داده مصنوعی در آزمون‌های بعدی؛ هیچ سیستم واقعی یا secret provider لمس نشود.
- Keep PR #220 Draft; no merge or release.

## Tasks

- [x] **Step 1:** بازبینی جدول/triggerهای موجود و تطبیق قرارداد event store با state machine خالص.
- [x] **Step 2:** تثبیت idempotency، lock order، append-only، rollback و audit requirements.
- [x] **Step 3:** تعریف release دقیق allocation در bounce و reconciliation projection.
- [x] **Step 4:** ثبت تصمیم‌های باز clearing/journal، bank account، تاریخ ارزش، fee و bounce-after-clear.
- [x] **Step 5:** افزودن این قرارداد به `PROJECT_STATUS.md` و Issue #214.
- [x] **Step 6:** اجرای CI اسناد/Host و باز نگه‌داشتن Draft تا بازبینی مالی/امنیتی و دریافت Deep Research.

## Exit Gate

- [ ] مسئول مالی مدل حسابداری، release در bounce، bank/liquidity account و journal lines را کتبی تأیید کرده است.
- [ ] مسئول امنیت Keyring loader، secret-store backup/recovery، retention و incident response را بازبینی کرده است.
- [ ] گزارش Deep Research مرجع به مخزن یا Project پیوند شده است.

**وضعیت فعلی:** هر سه گیت انسانی/مرجع بالا باز هستند. تا بسته‌شدن آن‌ها هیچ Migration، posting، event persistence یا endpoint جدیدی پیاده‌سازی نمی‌شود؛ تغییر فنی بیشتری در این مسیر انجام ندهید و مانع را گزارش کنید.


## Verified Evidence

- Draft PR: [#220](https://github.com/davoodmehraban89/Factor-easyPro/pull/220), stacked on [PR #219](https://github.com/davoodmehraban89/Factor-easyPro/pull/219).
- Exact verified SHA: `6dd9d1b32bc5886030c33ae3b9d50a0c7cf1d031`.
- Exact GitHub Actions evidence: [run 52960332315](https://github.com/davoodmehraban89/Factor-easyPro/actions/runs/52960332315) — success on `tax-math`, PostgreSQL 16/18, full Host tests, cheque Backup/Restore and Clippy.
- This PR contains only specification, plan and CI branch trigger; no SQL, migration, production code, journal or HTTP.
- The next implementation is intentionally blocked on written finance/security review and the missing Deep Research artifact.
