# Tiny Remote

Windows용 원격 화면 공유 및 제어 프로그램입니다. 메인 PC에서 Rust 뷰어를 열고 클라이언트 PC의 주 모니터를 보면서 마우스와 키보드를 사용할 수 있습니다. 오른쪽 PowerShell 패널은 메인 PC에서 실행됩니다.

**[최신 버전 다운로드](https://github.com/kkalrak/tiny_remote/releases/latest)** · [설치 및 사용 안내](NETWORK.md)

## 시작하기

1. 메인 PC에서 [서버 ZIP](https://github.com/kkalrak/tiny_remote/releases/latest/download/TinyRemote-server.zip)을 풀고 `listen-ip.txt`에 메인 PC의 IPv4 주소를 입력합니다.
2. 클라이언트 PC에서 [클라이언트 ZIP](https://github.com/kkalrak/tiny_remote/releases/latest/download/TinyRemote-client.zip)을 풀고 `main-pc.txt`에 같은 메인 PC 주소를 입력합니다.
3. 메인 PC에서 `tr_viewer.exe`를 실행한 뒤 공유할 PC에서 `TinyRemoteClient.exe`를 실행합니다. 공유를 끝내려면 클라이언트 트레이 메뉴에서 **공유 종료**를 선택합니다.
4. 특정 PC를 선택하려면 뷰어 왼쪽 위 **클라이언트 IP**를 누르고 해당 PC의 IPv4 주소를 입력한 뒤 Enter를 누릅니다. 처음에는 현재 연결을 전환하고, 이후 다른 주소를 입력하면 새 창이 열립니다.

> **사용 범위** · 기본 주소는 로컬 테스트용 `127.0.0.1`입니다. 화면 및 제어 연결에는 인증과 암호화가 없습니다. 허가받은 PC와 접근이 통제되는 테스트 네트워크에서만 사용하고 TCP 7010 및 8554를 인터넷에 노출하지 마세요.

## 주요 기능

- IP별 독립 뷰어, CSV 바로가기 생성, 자동 재접속
- 양방향 텍스트·이미지·파일 전송 및 선택적 [인증서 페어링](NETWORK.md#전송-페어링)
- 파일 드래그 앤 드롭, 전송 진행률과 속도 표시, 취소 및 이어받기
- FFmpeg와 MediaMTX 기반 H.264 스트리밍 및 뷰어별 해상도 제한
- 화면과 분리된 PowerShell 패널, 15%·30% 너비 전환 및 재시작
- Codex, Claude, OpenCode, Pi용 명령 입력 버튼과 창별 MCP 서버

에이전트 CLI는 별도로 설치합니다. 버튼을 누르면 명령이 입력되고 Enter를 누르면 실행됩니다. **일부 명령은 승인 절차와 샌드박스를 생략합니다.** 실행 전 [옵션과 권한 범위](NETWORK.md#powershell과-에이전트)를 확인하세요.

수동·에이전트 전송 모두 승인 없이 바로 처리합니다. [전용 ZIP과 TLS 페어링](NETWORK.md#전송-페어링)은 전송 암호화와 상대 인증을 위해 사용합니다. 양쪽 모두 v0.6.0 이상으로 업데이트하세요. 뷰어와 함께 제공되는 `tr_transfer.exe`는 같은 폴더에 두세요. [전송 방법과 제한 사항](NETWORK.md#클립보드와-파일-전송)을 확인하세요.

## 소스 빌드

Windows x64에서 Rust, .NET Framework C# 컴파일러, FFmpeg, MediaMTX를 준비합니다. 저장소 루트에서 PowerShell로 실행합니다.

```powershell
.\Test.ps1 -Portable
.\Build-Portable.ps1 -Zip
```

결과물은 `dist`에 생성됩니다. [빌드 도구 경로와 테스트 조건](NETWORK.md)을 참고하세요.
