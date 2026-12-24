//! 도우미(`service host`)가 앉은 자리: 이 컴퓨터 앞의 세션과 거기 로그인한 사용자.

use std::fs::File;
use std::io;
use std::net::IpAddr;
use std::os::windows::io::RawHandle;
use std::path::PathBuf;
use std::time::Duration;

use thuminal_ipc::{Reader, Writer};
use thuminal_protocol::paths::{Paths, WINDOWS_HOME};
use thuminal_protocol::screen_service::{Answer, Ask, PIPE};
use thuminal_tailnet::TailscaleAt;
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_LocalAppData};

use crate::attention::{Policy, policy};
use crate::guard::{self, Account};
use crate::install::{Installed, installed_here, tailscale};
use crate::launch::{Child, Stdio, launch, pipe};
use crate::talk::ask;
use crate::token::{As, Sid, Token, owner};

pub struct Seat {
    session: u32,
    user: Sid,
    installed: Installed,
    tailscale: TailscaleAt,
}

impl Seat {
    /// 서비스가 띄운 도우미가 맨 먼저 부른다. SYSTEM 이 아니거나 사용자가 바꿀 수 있는 자리에서 돌면 거절한다
    pub fn take() -> Result<Self, String> {
        let me = Token::of_this_process()?;
        if !me.user()?.is_system() {
            return Err("이 명령은 서비스가 부른다".into());
        }
        let session = me.session()?;
        let user = Token::of_session(session)?.user()?;
        Ok(Self { session, user, installed: installed_here()?, tailscale: tailscale()? })
    }

    /// 지금 로그인한 사용자. 앉을 때와 다른 사람이면 오류다
    fn token(&self) -> Result<Token, String> {
        let token = Token::of_session(self.session)?;
        if token.user()? == self.user { Ok(token) } else { Err("로그인한 사용자가 바뀌었다".into()) }
    }

    /// 그 사용자의 데몬에 붙는다. 파이프 이름은 누구나 먼저 차지할 수 있으므로, 낸 쪽이 이 세션의 그 사용자인지 본다
    pub async fn daemon(&self) -> io::Result<(Reader, Writer)> {
        let home = self.token().and_then(|t| t.folder(&FOLDERID_LocalAppData).ok_or("사용자의 데이터 폴더를 찾지 못했다".into())).map_err(io::Error::other)?;
        thuminal_ipc::connect_checked(&Paths::new(home.join(WINDOWS_HOME)).socket(), |pipe| self.is_ours(pipe).map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))).await
    }

    fn is_ours(&self, pipe: RawHandle) -> Result<(), String> {
        let server = Token::of_pipe_server(pipe)?;
        let (who, session, owner) = (server.user()?, server.session()?, owner(pipe)?);
        // 관리자로 실행한 데몬의 파이프는 주인이 관리자 그룹이다
        if who != self.user || session != self.session || !(owner == self.user || owner.is_administrative()) {
            return Err(format!("다른 사용자의 데몬이다 ({who}, 세션 {session}, 주인 {owner})"));
        }
        Ok(())
    }

    /// 이 상대를 들여도 되나. 데몬이 이미 봤어도 스스로 다시 본다. 확인하지 못하면 오류다
    pub async fn vet(&self, from: IpAddr) -> Result<(), String> {
        guard::from_outside(from, &crate::address::own_addresses()?)?;
        let tailnet = self.tailscale.status().await?;
        let now = Account { control: self.tailscale.control().await?, user: tailnet.me.user };
        guard::same_account(from, &self.installed.account, &now, &tailnet)
    }

    pub fn may_listen(&self, at: IpAddr) -> Result<(), String> {
        guard::may_listen(at, &crate::address::own_addresses()?)
    }

    /// 돌려준 값이 사는 동안 이 스레드가 로그인한 사용자가 된다
    pub fn become_user(&self) -> Result<As, String> {
        self.token()?.become_user()
    }

    pub fn downloads(&self) -> Option<PathBuf> {
        self.token().ok()?.folder(&FOLDERID_Downloads)
    }

    pub fn desktop(&self) -> Option<PathBuf> {
        self.token().ok()?.folder(&FOLDERID_Desktop)
    }

    /// 이 실행 파일을 로그인한 사용자의 권한으로 띄우고 표준 출력을 받는다. 그쪽이 쓴 것은 사용자가 쓴 것이라 믿지 않는다
    pub fn as_user(&self, args: &[&'static str]) -> Result<(Child, File), String> {
        let out = pipe()?;
        let child = launch(self.token()?.raw(), &self.installed.exe, args, Stdio { output: Some(&out.write), ..Default::default() })?;
        Ok((child, File::from(out.read)))
    }

    /// Ctrl+Alt+Del 을 보낼 수 있나
    pub fn can_send_attention(&self) -> bool {
        policy() == Policy::Allowed
    }

    pub async fn send_attention(&self) -> Result<(), String> {
        let asked = async {
            let (mut rd, mut wr) = thuminal_ipc::connect_system(PIPE).await.map_err(|e| e.to_string())?;
            ask(&mut rd, &mut wr, &Ask::Attention).await
        };
        match tokio::time::timeout(Duration::from_secs(3), asked).await {
            Ok(Ok(Answer::Done)) => Ok(()),
            Ok(Ok(Answer::Refused { message })) | Ok(Err(message)) => Err(message),
            Ok(Ok(a)) => Err(format!("서비스가 다른 답을 했다: {a:?}")),
            Err(_) => Err("서비스가 답하지 않는다".into()),
        }
    }
}
