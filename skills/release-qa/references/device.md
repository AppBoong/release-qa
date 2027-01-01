# 실제 아이폰으로 하기

`qaphone`은 이 스킬에 든 작은 도구다. Xcode가 기기와 이야기할 때 쓰는 Apple의 CoreDevice 통로로 화면을 읽고 손가락, 버튼, 키보드 입력을 보낸다. 앱에 아무것도 넣지 않는다.

- iOS 27 이상, 화면이 하나인 아이폰만 된다. iPad와 접는 아이폰은 시뮬레이터로 한다.
- Apple이 문서로 약속한 통로가 아니다. iOS나 Xcode가 바뀌면 안 될 수 있다. 안 되면 사용자가 직접 누르고 결과를 말해 주는 방식으로 바꾼다.

## 준비

```bash
sh "$SKILL/scripts/setup.sh"              # 처음 한 번 빌드. Rust 1.89 이상이 필요하다
Q=~/.release-qa/bin/qaphone
$Q devices
```

기기가 안 보이면 사용자에게 부탁한다: 케이블로 연결, 잠금 해제, "이 컴퓨터를 신뢰" 누르기, 설정 > 개인정보 보호 및 보안 > 개발자 모드 켜기.

개발자 서비스가 없다고 나오면 잠금을 푼 상태에서 한 번 실행한다.

```bash
xcrun devicectl device info ddiServices --device <UDID>
```

Rust를 설치하거나 올리는 것은 사용자에게 묻고 한다.

## 앱 설치

1. 이미 깔린 앱인지 본다: `xcrun devicectl device info apps --device <UDID> --bundle-id <번들 ID>`
2. 저장소의 빌드 설정과 서명 팀으로 빌드한다. 개발용 번들 ID가 따로 있으면 그것을 쓴다. 쓰던 앱과 나뉘어 안전하다.
3. 덮어 설치하면 자료가 남는다. 그래도 새 코드가 자료 형식을 바꿀 수 있으니, 쓰던 앱이면 먼저 묻는다.

```bash
xcodebuild build -project <proj> -scheme <scheme> -destination "id=<UDID>" -derivedDataPath <폴더> -allowProvisioningUpdates
xcrun devicectl device install app --device <UDID> <폴더>/Build/Products/Debug-iphoneos/<App>.app
```

처음이면 아이폰에서 개발자를 신뢰해야 열린다. 이 선택은 사용자가 한다.

## 세션

```bash
$Q start --device <UDID> --app <번들 ID> --evidence <증거 폴더>
$Q scenario U-01
$Q launch --fresh
$Q tap "저장"
$Q stop
```

- 만지는 동안 도구가 아이폰의 화면 공유를 켠다. 표시가 뜰 수 있으니 미리 알려 둔다. 그동안 카메라 화면은 회색으로 멈춘다. 카메라를 볼 때는 30초 기다리거나 `shot`을 쓴다. 앱 버그로 적지 않는다.
- 움직임은 모두 새 화면을 돌려준다. 요소 번호 `e3`은 다음 읽기까지만 쓴다.
- 이름으로 누를 때 같은 이름이 둘이면 도구가 거절한다. 번호로 고른다.
- 점검할 앱이 앞에 없으면 누르지 않는다. 시스템 알림, 공유 시트, 사진 고르기처럼 앱 밖에서 온 화면은 시험의 일부일 때만 `--system`을 붙인다. 이런 시트의 내용은 글로 나오지 않는다. `shot`으로 보고 좌표로 누른다. 권한 허용은 사용자가 맡긴 때만 한다.
- 홈 화면, 잠금 화면, 다른 앱은 누르지도 읽어 주지도 않는다. 시스템 알림은 점검할 앱의 이름이 적힌 것만 누른다. 도구가 못 알아보는 알림은 사용자에게 눌러 달라고 한다.
- `the screen has changed since it was read`는 누르지 않았다는 뜻이다. 함께 나온 새 화면을 보고 다시 정한다.
- `(nothing changed on screen)`은 눌렀지만 화면이 그대로라는 뜻이다. 느린 것일 수 있으니 바로 되풀이하지 말고 `wait`이나 `shot`으로 본다.
- `done, but the new screen could not be read`는 이미 눌렀다는 뜻이다. 다시 누르기 전에 `screen`으로 본다.
- 도구가 만든 세션만 닫는다. 이미 열린 세션이 있으면 다른 일이 쓰고 있는지 묻는다.

## 자주 쓰는 것

| 하고 싶은 것 | 명령 |
|---|---|
| 뒤로 밀기 | `swipe 1,400 300,400` |
| 길게 누르기, 두 번 누르기 | `tap e4 --hold 900`, `tap e4 --twice` |
| 안 보이는 줄 찾기 | `scroll down --until "개인정보"` |
| 글 넣기 | 칸을 누른 뒤 `type "글"`. 한글, 영문, 숫자, 흔한 기호가 된다. 이모지는 안 된다 |
| 화면 키보드로 넣기 | `key` 요소를 직접 누른다. 키보드가 화면을 가리는지 볼 때도 쓴다 |
| 앱을 나갔다 오기 | `press home`, `launch` |
| 강제 종료 뒤 다시 열기 | `launch --fresh` |
| 불러오기 기다리기 | `wait --gone "불러오는 중" --within 30` |

`type`은 외장 키보드를 잠깐 붙였다 떼는 방식이다. 그동안 화면 키보드가 사라진다. 한글은 아이폰에 한국어 키보드가 있어야 하고, 영어로 들어가면 지구본 키로 한국어 키보드를 한 번 띄운 뒤 다시 한다. 자동 수정 때문에 글이 달라지면 도구가 알려 준다.

## Apple 도구로 하는 것

`xcrun devicectl device …`에 이미 있는 것은 그것을 쓴다. 모두 `--device <UDID>`를 붙인다.

| 시험 | 명령 |
|---|---|
| 다크 모드 | `settings appearance` |
| VoiceOver | `settings voiceover --enable`, `--disable`. 바꾼 뒤 화면을 새로 읽는다 |
| 위치 | `simulate location coordinate …`, 끝나면 `simulate location clear` |
| 가로 화면 | `orientation set …` |
| 상태 표시줄 꾸미기 | `simulate statusBar` |
| 앱 안 파일 | `info files`, `copy from` |
| 크래시 기록 | `info files --domain-type systemCrashLogs` |

옵션은 `--help`로 확인하고 쓴다. 시작 전에 지금 값을 적어 두고 끝나면 되돌린다. `reboot`, `uninstall`, `settings reset`, `rename`은 사용자가 그 말을 했을 때만 쓴다.

## 사람이 있어야 하는 것

한 번에 모아 부탁한다. 무엇을 하고 무엇이 보여야 하는지 한 줄씩 적는다.

- 잠금과 잠금 해제, Face ID, 비밀번호 칸
- 계정 로그인, 실제 결제 확인
- 알림이 실제로 오는지, 소리와 진동, 카메라로 찍기
- 아이폰을 들고 걸어야 하는 것, 블루투스 기기

## 안 될 때

| 증상 | 할 일 |
|---|---|
| 화면이 꺼졌다고 함 | 사용자가 잠갔을 수 있다. 풀어 달라고 하고 기다린다 |
| 화면을 못 읽음 | `shot`으로 본다. 움직이는 화면이면 멈춘 뒤 다시. 계속 안 되면 `fix-reader` |
| 눌렀는데 그대로 | 사진으로 본다. 다른 것이 덮었거나 꺼진 버튼이다. 좌표로 한 번 더 해 보고, 그래도 같으면 사용자가 눌러 본다 |
| 사진에서 좌표를 재야 함 | 사진의 픽셀에 (`screen` 첫 줄의 너비 ÷ 사진의 너비)를 곱한다 |
| 글자는 눌리는데 줄 가운데는 안 눌림 | 앱이 글자 위에서만 반응하는 것이다. 사람도 똑같이 겪으니 앱 문제로 적는다 |
| 화면 공유를 거절함 | 통화, 녹화, 카메라가 쓰는 중이다. 끝난 뒤 다시 |
| `stop`이 화면 공유가 남았다고 함 | 세션을 한 번 더 열고 닫는다. 남으면 아이폰의 카메라가 한동안 안 된다 |
| 연결이 끊김 | 일부러 뽑았는지 묻는다. 아니면 다시 연결하고 이어서 한다 |
