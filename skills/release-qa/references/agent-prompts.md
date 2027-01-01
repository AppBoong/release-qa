# 영역별 코드 검토 프롬프트

Agent 도구로 한 메시지에서 동시에 띄운다. 코드 검토용 에이전트가 있으면 그것을, 없으면 일반 에이전트를 쓴다.
`<…>`를 앱에 맞게 채운다. 각 프롬프트 끝에 `pitfalls.md`에서 해당 영역 번호의 항목을 짧게 붙인다.

## 공통 머리말 (모든 프롬프트 앞)

```
Pre-submission QA code audit (read-only, do NOT edit files) of <앱 이름>, a <플랫폼/프레임워크> app in <레포 경로>.
<앱 한 줄 설명>. Specs: <시나리오 문서>, <인수 조건 문서>, <영역 관련 명세>.
For each finding give: severity (Critical/High/Medium/Low), file:line, the concrete user steps that trigger it,
expected vs actual, and confidence. Only report issues you verified by reading the code path end to end;
list unverified suspicions separately and briefly. Also list what you traced and found OK.
Check these known pitfalls first: <pitfalls.md에서 고른 항목 요약>.
Also suggest up to 5 user scenarios in your area that are missing from <시나리오 파일>, each with its file:line.
Final answer: a concise table plus short notes.
```

## A. 인증·세션·생명주기

```
Your area: authentication, session and app lifecycle. Read: <루트 뷰, 앱 모델, 인증·세션·생체·복구 모듈 경로>.
Trace these user scenarios through the code and find real bugs (wrong behavior a user would hit), not style:
1. Cold launch -> (app lock, if any) -> sign-in correct/incorrect; failed-attempt delay escalates, survives restart, resets after success.
2. Biometric path: success, cancel, failure, biometrics changed.
3. Second factor (if any): partial-auth window, switching to another app and back, wrong code feedback and limits.
4. Signed in -> background/foreground within and beyond timeout -> device lock -> app kill: keys/session cleared, app-switcher snapshot hidden.
5. Manual lock: immediate, nothing sensitive visible, all sheets closed.
6. Forgotten password and account recovery flows, including cancel and second factor.
7. Changing the password or security settings from Settings: re-auth required, validation same as onboarding, cancel keeps old values, re-auth sheet actually appears over Settings.
```

## B. 자료·가져오기·내보내기·저장

```
Your area: user content. Read: <목록·상세·추가·내보내기 화면, 저장소·인덱스·가져오기·내보내기 모듈 경로>.
Trace end to end and find real bugs a user would hit:
1. Every import path (photos multi-select with partial failure and cancel, files, camera, paste, scan, audio, notes); nothing is lost when a step is declined.
2. Quota/plan limits refused before commit; trash counted; over-limit user can still view/export/delete.
3. Viewing each type (image, video, document, unsupported); playback stops on lock; editing where the spec allows it.
4. Folders: create, nest, rename, move (no cycles), delete with/without contents — and that every model function has a UI caller.
5. Tags/favorites/bulk actions/search filters/sort and view settings persistence.
6. Trash: move, restore, expiry, empty; usage updates.
7. Export/share: re-auth, warnings, cancel sends nothing, temp files cleaned, failures reported (no try? swallowing).
8. Delete-all: correct scope kept/deleted, failure reported.
9. Consistency: interrupted import, orphan files, DB vs file mismatch, concurrent operations.
```

## C. 온보딩·주요 화면·설정·현지화

```
Your area: onboarding, main screens, settings, localization, appearance. Read: <온보딩·설정·디자인·현지화 모듈, 루트 뷰, 문자열 카탈로그, Info.plist>.
Trace and find real bugs a user would hit:
1. First-launch onboarding for each plan: every step forward AND back, app killed mid-onboarding (what is kept/discarded), required acknowledgements, entry test.
2. The first screen a reviewer sees: every control works and nothing intercepts taps.
3. Each setting: is it read anywhere? does it apply immediately or after relaunch? stored in one place only?
4. Language switch (all supported languages, RTL), dark/light, Dynamic Type: stale static strings, hard-coded English, plural forms, format specifier mismatches, truncation-prone strings.
5. Review prompt timing, notification permission timing, foreground notifications.
```

## D. 구독·권한·심사 규정

```
Your area: billing, entitlements and App Review rules (3.1.1, 3.1.2, 2.1, 2.3.1, 5.1.1). Read: <결제·권한·페이월 모듈, 프리미엄 화면, StoreKit 설정, Info.plist, 스토어 문구 문서>.
Trace and find real bugs or review-rejection risks:
1. Paywall: localized price/period from StoreKit, trial wording only for eligible users and stating what is charged after the trial and how to cancel, Terms and Privacy links working, Restore, Close/Start free.
2. Purchase success, cancel, pending (Ask to Buy), failure, offline: state transitions; unverified transactions never grant access; status lag after a finished transaction.
3. Expiry/refund/revocation: paid features degrade per spec without deleting data.
4. Resubscribe; restore on reinstall grants entitlement only.
5. Transaction updates listener at launch, finish() called, re-check on foreground.
6. Feature gates enforced at the action, not only hidden in UI.
7. Every benefit promised on the paywall and in the store listing exists in the app.
Separate App Review rejection risks from functional bugs.
```
