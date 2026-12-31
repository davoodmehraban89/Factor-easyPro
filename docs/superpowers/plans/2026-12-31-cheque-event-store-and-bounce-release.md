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

- [ ] **Step 1:** بازبینی جدول/triggerهای موجود و تطبیق قرارداد event store با state machine خالص.
- [ ] **Step 2:** تثبیت idempotency، lock order، append-only، rollback و audit requirements.
- [ ] **Step 3:** تعریف release دقیق allocation در bounce و reconciliation projection.
- [ ] **Step 4:** ثبت تصمیم‌های باز clearing/journal، bank account، تاریخ ارزش، fee و bounce-after-clear.
- [ ] **Step 5:** افزودن این قرارداد به `PROJECT_STATUS.md` و Issue #214.
- [ ] **Step 6:** اجرای CI اسناد/Host و باز نگه‌داشتن Draft تا بازبینی مالی/امنیتی و دریافت Deep Research.

## Exit Gate

هیچ Migration یا posting پیاده‌سازی نشود تا مسئول مالی مدل حسابداری و مسئول امنیت Keyring/retention را تأیید کنند. اگر فقط همین تأییدها و ارائه Deep Research باقی ماند، تغییر فنی بیشتری ایجاد نکنید و مانع را گزارش کنید.
