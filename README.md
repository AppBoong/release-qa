# release-qa

iOS 앱을 출시하기 전에, 에이전트가 **실제 아이폰을 직접 눌러 보며** 점검하는 [Claude Code](https://claude.com/claude-code) 플러그인입니다.

*A Claude Code plugin, written in Korean, that writes QA scenarios from an iOS app's code and docs, adds the ones you type yourself, and runs them by operating a connected iPhone.*

## 하는 일

1. 앱 코드와 문서를 읽고 QA 시나리오를 만듭니다. 시나리오마다 근거가 된 파일을 적습니다.
2. 내가 쓴 시나리오를 더합니다. 한 문장이면 됩니다. 원문은 그대로 보관하고 다음 QA 때도 함께 돌립니다.
3. 연결한 아이폰에서 앱을 열고, 누르고, 글을 넣고, 결과를 읽습니다.
4. 코드 검토를 함께 하고, 등급별 문제와 제출 가능 여부를 보고합니다.
5. 고르면 고치고, 실패했던 시나리오를 다시 돌립니다.

아이폰에서 본 것, 시뮬레이터에서 본 것, 코드로만 본 것은 나눠 적습니다.

## 필요한 것

- Mac과 Xcode 27 이상
- iOS 27 이상 아이폰, 개발자 모드. iPad와 접는 아이폰은 아직 안 됩니다.
- Rust 1.89 이상. 아이폰 조작 도구를 처음 한 번 빌드할 때 씁니다: `brew install rust`
- 시뮬레이터까지 쓰려면 Xcode > Settings > Intelligence > Model Context Protocol에서 **Allow External Agents to Use Xcode Tools**를 켭니다.

아이폰이 없으면 시뮬레이터로 합니다.

## 설치

```bash
claude plugin marketplace add AppBoong/release-qa
```

```bash
claude plugin install release-qa@release-qa
```

새 세션에서 `/release-qa:release-qa`로 부르거나, 그냥 말해도 됩니다.

- "실기기로 QA 해 줘"
- "시나리오 추가: 저장하다가 앱을 꺼도 글이 남아 있어야 해"
- "U-02만 다시 돌려 줘"

## 아이폰 조작 도구

`skills/release-qa/device`에 소스가 있습니다. Xcode가 기기와 이야기할 때 쓰는 CoreDevice 통로로 화면을 읽고 터치를 보냅니다. 앱에 아무것도 넣지 않아도 됩니다.

- 점검할 앱이 앞에 있을 때만 누릅니다. 시스템 알림과 공유 시트는 `--system`을 붙인 명령으로만 누릅니다. 읽은 뒤 화면이 바뀌었으면 누르지 않고 새 화면을 보여 줍니다.
- 입력한 글은 기록에 글자 수만 남깁니다. 비밀번호 칸의 값은 보여 주지 않고, 클립보드는 읽지도 바꾸지도 않습니다.
- 사진과 기록은 저장소가 아니라 `~/.release-qa/`에 둡니다. 밖으로 보내지 않습니다.
- 홈 화면이나 다른 앱이 앞에 있으면 내용을 읽어 주지도, 찍지도 않습니다.
- iOS 27.3.1 아이폰에 케이블로 연결해 확인했습니다. Wi-Fi 연결은 아직 시험하지 않았습니다.
- Apple이 공개 문서로 약속한 통로가 아닙니다. iOS가 바뀌면 안 될 수 있습니다.

기기 통신에는 [idevice](https://github.com/jkcoxson/idevice)(MIT) 라이브러리를 씁니다. 통신 규칙을 알아낼 때 [DeviceSteer](https://github.com/sunghyun-k/devicesteer)와 [iphone-cli](https://github.com/HyunSeob/iphone-cli)의 공개 기록을 참고했습니다. 두 도구는 들어 있지 않고, 설치할 필요도 없습니다.

## 묻고 하는 일

앱 삭제, 쌓인 자료를 바꾸는 시험, 권한 허용, 로그인, 결제, `push`, 빌드 업로드는 먼저 묻습니다. 심사 제출은 하지 않습니다.

## 이어지는 스킬

[app-idea-discovery](https://github.com/AppBoong/app-idea-discovery) → [reverse-prompting](https://github.com/AppBoong/reverse-prompting) → [ios-poc](https://github.com/AppBoong/ios-poc) → **release-qa**

## 라이선스

[MIT](LICENSE)
