// 폰 화면(MobileApp · MobileSettings)이 같이 쓰는 조각.

import { ArrowLeftIcon, CaretDownIcon } from "@phosphor-icons/react";

import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "./components/ui/dropdown-menu";

/** 화면 머리: 뒤로 단추, 제목 · 부제, 오른쪽 메뉴. pick 을 주면 제목을 눌러 펼치는 목록이 된다 */
export function Header({ title, sub, back, right, pick, pickLabel }: { title: React.ReactNode; sub?: React.ReactNode; back?: () => void; right?: React.ReactNode; pick?: React.ReactNode; pickLabel?: string }) {
  const names = (
    <>
      <div className="flex min-w-0 items-center gap-1">
        <div className="min-w-0 truncate text-[15px] font-semibold">{title}</div>
        {pick && <CaretDownIcon className="size-3.5 shrink-0 text-muted-foreground" />}
      </div>
      {sub ? <div className="truncate text-[11px] text-muted-foreground">{sub}</div> : null}
    </>
  );
  return (
    <div className="flex h-12 shrink-0 items-center gap-1 border-b px-1.5">
      {back ? (
        <button className="flex size-9 shrink-0 items-center justify-center rounded-md active:bg-accent" onClick={back} aria-label="뒤로">
          <ArrowLeftIcon className="size-5" />
        </button>
      ) : (
        <span className="w-2" />
      )}
      {pick ? (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild>
            <button className="flex h-11 min-w-0 flex-1 flex-col justify-center rounded-md px-1 text-left active:bg-accent" aria-label={pickLabel}>
              {names}
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" className="max-h-[70vh] w-[min(22rem,calc(100vw-1rem))]">
            {pick}
          </DropdownMenuContent>
        </DropdownMenu>
      ) : (
        <div className="min-w-0 flex-1">{names}</div>
      )}
      {right}
    </div>
  );
}
