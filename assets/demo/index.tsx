import { ArrowRight, Laptop, Monitor, PcCase, SquareTerminal, type LucideIcon } from 'lucide-react'
import { Bar, Stage, Text, type Act } from '../../kit'
import './batonswitch.css'

// BatonSwitch hands one monitor between three computers. The stage is the screen
// itself. Each computer shows its own desktop; BatonSwitch's panel opens from that
// computer's tray, a row is clicked, the monitor blacks out for a beat (the
// input really switching) and the next computer's desktop comes up with its
// own cursor. Three hand-offs bring it back to the opening frame.

type Os = 'ubuntu' | 'mac' | 'win'
type S = { os: Os; open: boolean; switching: Os | null; dark: boolean; arrived: Os | null }

const initial: S = { os: 'ubuntu', open: true, switching: null, dark: false, arrived: null }

const DEVICES: { id: Os; name: string; port: string; icon: LucideIcon; keys: string }[] = [
  { id: 'win', name: 'Windows 主机', port: 'HDMI', icon: PcCase, keys: '1' },
  { id: 'ubuntu', name: 'Ubuntu 主机', port: 'DP', icon: SquareTerminal, keys: '2' },
  { id: 'mac', name: 'MacBook Pro', port: 'Type-C', icon: Laptop, keys: '3' },
]

const ORDER: Os[] = ['mac', 'win', 'ubuntu']

// Where each computer's own cursor happens to be when its desktop appears.
const REST: Record<Os, { x: number; y: number }> = {
  ubuntu: { x: 520, y: 250 },
  mac: { x: 470, y: 230 },
  win: { x: 540, y: 250 },
}

async function script(a: Act<S>) {
  await a.wait(1100)
  for (const next of ORDER) {
    a.mark(`to-${next}`)
    await a.move({ at: `row-${next}`, x: 0.69, y: 0.6 })
    await a.wait(180)
    await a.click()
    await a.set({ switching: next })
    await a.wait(960)
    // The monitor drops the signal while it changes input.
    await a.set({ dark: true })
    await a.wait(170)
    await a.snap({ os: next, open: false, switching: null, arrived: null })
    a.place(REST[next])
    await a.wait(300)
    await a.set({ dark: false })
    await a.wait(520)
    await a.move({ at: `tray-${next}`, x: 0.5, y: 0.5 })
    await a.click()
    await a.set({ open: true, arrived: next })
    await a.wait(next === 'ubuntu' ? 1500 : 900)
  }
  // The dot's arrival has played; return to the opening state exactly.
  await a.snap({ arrived: null })
}

function Tray({ os }: { os: Os }) {
  return (
    <span className="bt-tray" data-target={`tray-${os}`}>
      <Monitor size={14} strokeWidth={1.75} />
    </span>
  )
}

function Desktop({ os, show }: { os: Os; show: boolean }) {
  return (
    <div className={`bt-desk bt-desk-${os}`} data-show={show || undefined}>
      <div className="bt-wall" />
      {os === 'ubuntu' && (
        <>
          <div className="bt-topbar">
            <Bar w={30} h={6} tone={4} />
            <Bar w={64} h={6} tone={5} />
            <span className="bt-bar-right">
              <Tray os="ubuntu" />
              <Bar w={12} h={10} r={3} tone={4} />
              <Bar w={12} h={10} r={3} tone={4} />
            </span>
          </div>
          <div className="bt-dock-left">
            {[0, 1, 2, 3].map((i) => <span key={i} className="bt-app" />)}
          </div>
        </>
      )}
      {os === 'mac' && (
        <>
          <div className="bt-menubar">
            <span className="bt-bar-left">
              <Bar w={12} h={12} r={6} tone={5} />
              <Bar w={34} h={6} tone={5} />
              <Bar w={22} h={6} tone={4} />
              <Bar w={26} h={6} tone={4} />
            </span>
            <span className="bt-bar-right">
              <Tray os="mac" />
              <Bar w={12} h={10} r={3} tone={4} />
              <Bar w={52} h={6} tone={5} />
            </span>
          </div>
          <div className="bt-dock-bottom">
            {[0, 1, 2, 3, 4, 5].map((i) => <span key={i} className="bt-app" />)}
          </div>
        </>
      )}
      {os === 'win' && (
        <div className="bt-taskbar">
          <span className="bt-task-apps">
            {[0, 1, 2, 3, 4].map((i) => <span key={i} className="bt-app" />)}
          </span>
          <span className="bt-bar-right">
            <Tray os="win" />
            <Bar w={12} h={10} r={3} tone={4} />
            <span className="bt-clock">
              <Bar w={34} h={5} tone={5} />
              <Bar w={44} h={5} tone={4} />
            </span>
          </span>
        </div>
      )}
      <div className="bt-window">
        <div className="bt-window-bar">
          <Bar w={110} h={6} tone={3} />
        </div>
        <div className="bt-window-body">
          <div className="bt-thumb" />
          <div className="bt-lines">
            <Bar w={150} h={7} tone={4} />
            <Bar w={118} h={6} tone={3} />
            <Bar w={136} h={6} tone={3} />
            <Bar w={92} h={6} tone={3} />
          </div>
        </div>
      </div>
    </div>
  )
}

function Panel({ s }: { s: S }) {
  return (
    <div className={`bt-panel bt-panel-${s.os}`} data-open={s.open || undefined}>
      <div className="bt-head">
        <Text className="bt-mon">Redmi A27Q</Text>
        <Text className="bt-sub">3 / 3 台在线</Text>
      </div>
      <div className="bt-hair" />
      <div className="bt-rows">
        {DEVICES.map((d) => {
          const current = d.id === s.os
          const busy = d.id === s.switching
          const I = d.icon
          return (
            <div
              key={d.id}
              className="bt-row"
              data-target={`row-${d.id}`}
              data-current={current || undefined}
              data-busy={busy || undefined}
            >
              <I className="bt-icon" size={16} strokeWidth={1.75} />
              <Text className="bt-name">{d.name}</Text>
              <Text className="bt-port">{d.port}</Text>
              <span className="bt-slot">
                <span className="bt-state bt-on" data-show={current || undefined}>
                  <span className="bt-dot" data-pop={(current && s.arrived === d.id) || undefined} />
                  正在显示
                </span>
                <span className="bt-state bt-busy" data-show={busy || undefined}>切换中…</span>
                <span className="bt-state bt-go" data-show={(!current && !busy) || undefined}>
                  切换 <ArrowRight size={14} strokeWidth={2} />
                </span>
                <span className="bt-state bt-keys" data-show={(!current && !busy) || undefined}>
                  <span className="bt-kbd">Ctrl</span>
                  <span className="bt-kbd">Alt</span>
                  <span className="bt-kbd">{d.keys}</span>
                </span>
              </span>
              <span className="bt-progress" />
            </div>
          )
        })}
      </div>
    </div>
  )
}

export default function BatonSwitchDemo() {
  return (
    <Stage
      width={760}
      height={440}
      initial={initial}
      poster={initial}
      script={script}
      theme="dark"
      cursor={{ at: { at: 'tray-ubuntu', x: 0.5, y: 0.5 }, style: 'arrow', ripple: true }}
      className="bt-stage"
    >
      {(s) => (
        <div className="bt-screen" data-os={s.os}>
          <Desktop os="ubuntu" show={s.os === 'ubuntu'} />
          <Desktop os="mac" show={s.os === 'mac'} />
          <Desktop os="win" show={s.os === 'win'} />
          <Panel s={s} />
          <div className="bt-black" data-show={s.dark || undefined} />
        </div>
      )}
    </Stage>
  )
}
