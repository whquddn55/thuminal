# 서비스를 실제로 깔아 보는 시험(main.rs)의 준비. 가짜 Tailscale 을 Program Files 에 두고, 컨테이너 하나를 tailnet 의 다른 기기로 삼는다.
# 쓰고 버리는 CI 컴퓨터에서만 돈다.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:GITHUB_ACTIONS -ne 'true') { throw '이 컴퓨터에 서비스와 사용자를 만든다. CI 에서만 돌린다' }

$here = $PSScriptRoot
$out = New-Item -ItemType Directory -Force "$env:RUNNER_TEMP\peer"
$image = "mcr.microsoft.com/windows/nanoserver:$(if ([Environment]::OSVersion.Version.Build -ge 26100) { 'ltsc2025' } else { 'ltsc2022' })"

# 컨테이너에 VC 런타임이 없으므로 안에 넣어 빌드한다
rustc -O -C target-feature=+crt-static "$here\relay.rs" -o "$out\relay.exe"
rustc -O -C target-feature=+crt-static "$here\tailscale.rs" -o "$out\tailscale.exe"

if (Test-Path 'C:\Program Files\Tailscale') { throw '진짜 Tailscale 이 있다' }
New-Item -ItemType Directory 'C:\Program Files\Tailscale' | Out-Null
Copy-Item "$out\tailscale.exe" 'C:\Program Files\Tailscale\'
# 설치 프로그램이 넣은 것처럼 관리자 그룹이 주인이고, 만든 사람의 권한이 따로 없다
icacls 'C:\Program Files\Tailscale' /setowner '*S-1-5-32-544' /T /Q
icacls 'C:\Program Files\Tailscale' /reset /T /Q

# Tailscale 이 나눠 주는 주소처럼 보이는 네트워크. 이 컴퓨터가 100.64.0.1, 다른 기기가 100.64.0.2 다
Start-Service docker
docker network create -d nat --subnet 100.64.0.0/24 --gateway 100.64.0.1 tailnet
docker run -d --name peer --network tailnet --ip 100.64.0.2 -v "${out}:C:\peer" $image C:\peer\relay.exe
# Tailscale 이 넣는 것과 같은 규칙
New-NetFirewallRule -DisplayName 'tailnet (CI)' -Direction Inbound -Action Allow -LocalAddress 100.64.0.0/24 | Out-Null

# 다른 사용자
$password = "Tm1!$([Guid]::NewGuid().ToString('N').Substring(0, 10))"
net user thuminal-other $password /add | Out-Null
"THUMINAL_OTHER_PASSWORD=$password" >> $env:GITHUB_ENV

# 러너는 저절로 로그온하게 되어 있다. 그대로 두면 2022 의 잠금 화면에 사용자와 암호 칸이 나오지 않는다
$winlogon = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
Set-ItemProperty $winlogon AutoAdminLogon '0'
Remove-ItemProperty $winlogon ForceAutoLogon -ErrorAction SilentlyContinue

Start-Sleep 3
docker logs peer
Get-NetIPAddress -AddressFamily IPv4 | Format-Table IPAddress, InterfaceAlias
"THUMINAL_INSTALL_TESTS=1" >> $env:GITHUB_ENV
