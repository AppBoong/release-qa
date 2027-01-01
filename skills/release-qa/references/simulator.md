# 시뮬레이터로 하기

아이폰이 없을 때, 또는 자료를 지워야 하는 시나리오에 쓴다.

## 어느 시뮬레이터를 쓰나

1. 사용자나 저장소가 정한 시뮬레이터가 있으면 그것을 쓴다.
2. 없으면 이미 켜진 것, 그다음 목록에 있는 최신 아이폰.
3. 새 기기나 런타임을 만들거나 내려받지 않는다. 꼭 필요하면 먼저 묻고, 만든 것은 끝나고 지운다.

한 번에 한 대만 쓴다. 여러 대를 함께 돌리면 Mac이 멈출 수 있다. 시험을 돌릴 때도 `-parallel-testing-enabled NO`를 붙인다.

**남이 쓰고 있는지 먼저 본다.** 시작할 때와 시나리오마다 확인한다.

```bash
ps ax -o command | grep -E 'xcodebuild.*test|XCTRunner' | grep -v grep
```

돌고 있거나 내가 열지 않은 앱이 앞에 나오면 기다린다. 겹친 동안 나온 결과는 버리고 다시 한다.

## 새 설치 시험

앱이 이미 깔려 있으면 지우지 말고 번들 ID를 바꿔 따로 설치한다. 저장소가 번들 ID를 빌드 설정으로 두었으면 `xcodebuild` 뒤에 `<설정 이름>=<새 ID>`만 붙이면 된다. 확장과 앱 그룹의 ID도 따라 바뀌었는지 본다. 바꿀 수 없으면 지워도 되는지 묻는다.

프로젝트 파일이 없고 `Project.swift`(Tuist)나 `project.yml`(XcodeGen)이 있으면 먼저 생성하고, `.xcworkspace`가 생기면 `-project` 대신 `-workspace`를 쓴다. 의존성까지 몇 GB가 들 수 있으니 남은 공간을 보고, 빌드 폴더는 끝나면 지운다.

```bash
xcodebuild build -project <proj> -scheme <scheme> -destination "id=<시뮬레이터 ID>" -derivedDataPath <폴더>
xcrun simctl uninstall <시뮬레이터 ID> <번들 ID>     # 자료가 지워진다
xcrun simctl install <시뮬레이터 ID> <폴더>/Build/Products/Debug-iphonesimulator/<App>.app
xcrun simctl launch <시뮬레이터 ID> <번들 ID>
```

설치 직후 첫 실행은 느리다. 화면이 뜬 것을 보고 누른다. Mac이 바쁘면 화면이 몇 초 늦게 따라온다. 멈춘 것처럼 보여도 잠시 뒤 다시 찍어 보고 판단한다.

언어는 설정을 바꾸지 말고 실행 인자로 준다: `simctl launch <ID> <번들 ID> -AppleLanguages "(de)" -AppleLocale de_DE`. 다크 모드와 글자 크기는 시뮬레이터 전체에 걸리니 처음 값을 적어 두고 되돌린다.

## 권한이나 결제에 막힌 화면

- 권한: 시뮬레이터에서 줄 수 없는 권한이 있다(예: Screen Time). 화면이 그 뒤에 있으면 저장소 복사본에서 권한 확인만 건너뛴 실험 빌드를 만든다. 확인하려는 코드는 건드리지 않는다. 결과 메모에 "권한을 건너뛴 실험 빌드"라고 적고, 권한 자체는 "못함: 아이폰 필요"로 남긴다.
- 결제: StoreKit 설정 파일은 Xcode로 실행해야 붙는다. `simctl launch`로 열면 가격을 못 불러온다. Xcode MCP의 실행 도구를 쓰고, 안 되면 결제 단위 시험만 돌린 뒤 "못함"으로 적는다.

## 누르기

Claude 데스크톱 앱의 시뮬레이터 도구가 있으면 그것을, 아니면 Xcode MCP의 `DeviceInteraction…`을 쓴다. 둘을 함께 쓰지 않는다. 둘 다 없으면 `simctl`로 열고 찍는 것까지만 하고, 눌러 보지 못했다고 적는다.

- 좌표의 단위는 도구마다 다르다. 결과에 나온 기준을 본다.
- 스위치가 안 바뀌면 손잡이를 옆으로 밀어 본다. 시뮬레이터 탓일 수 있다.
- 비밀번호 칸은 붙여 넣기가 막힐 수 있다. 한 글자씩 넣는다.

## 시뮬레이터에서 볼 수 없는 것

실제 알림 수신, 진동, 카메라, 실제 손가락의 스크롤 느낌, 성능과 발열, 기기 잠금과 연결된 보호, 일부 권한과 Screen Time, 실제 결제. 이런 시나리오는 "못함: 아이폰 필요"로 적는다.

## 원인 확인 실험

원본을 따로 복사해 두고, 의심 코드를 바꿔 별도 `-derivedDataPath`로 빌드해 본다. 끝나면 원본을 되돌리고 `git diff`로 확인한 뒤 원래 빌드를 다시 설치한다. 커밋하지 않은 변경이 있으면 `git checkout`으로 되돌리지 않는다.

## 빌드 올리기 (사용자가 원할 때)

```bash
xcodebuild archive -project <proj> -scheme <scheme> -configuration Release \
  -destination "generic/platform=iOS" -archivePath build/<App>.xcarchive -allowProvisioningUpdates
xcodebuild -exportArchive -archivePath build/<App>.xcarchive -exportOptionsPlist ExportOptions.plist \
  -exportPath build/export -allowProvisioningUpdates
```

`ExportOptions.plist`에는 `method` `app-store-connect`, `destination` `upload`, `signingStyle` `automatic`을 넣는다. 처리가 끝나면 버전에 연결하고, 연결된 빌드 번호를 다시 읽어 확인한다. 수출 규정 질문의 답은 사용자가 정한다.
