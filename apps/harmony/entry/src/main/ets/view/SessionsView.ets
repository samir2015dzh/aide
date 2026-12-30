// The sessions (design 02-sessions): waiting on the owner, at work, the rest; each opens its page.

import { Session, SessionStatus } from '../core/gen/session';
import { model, Outcome, WORLD_KEY } from '../model/AppModel';
import { World } from '../model/World';
import { agentTitle, agoText, failureWords, stateWord, t, turnFailed } from '../model/Words';
import { BODY, openDetail, PAD, PageTitle, SectionHeader, SMALL, TINY } from './Style';

function world(tick: number): World {
  return model.world;
}

function title(s: Session): string {
  const x = s.title.trim();
  return x !== '' ? x : t('Untitled', '未命名');
}

function meta(w: World, s: Session): string {
  const parts: string[] = [];
  if (turnFailed(s) && s.progress !== null && s.progress.lastFailure !== null) {
    parts.push(failureWords(s.progress.lastFailure));
  } else if (s.status === SessionStatus.SESSION_STATUS_RUNNING || s.status === SessionStatus.SESSION_STATUS_QUEUED) {
    parts.push(agentTitle(s.agent));
  }
  parts.push(w.projectTitle(s.machineId, s.projectId));
  parts.push(w.machineName(s.machineId));
  return parts.join(' · ');
}

function stateColor(s: Session): Resource {
  if (turnFailed(s)) return $r('app.color.error_text');
  switch (s.status) {
    case SessionStatus.SESSION_STATUS_WAITING_INPUT: return $r('app.color.caution_text');
    case SessionStatus.SESSION_STATUS_RUNNING:
    case SessionStatus.SESSION_STATUS_QUEUED:
    case SessionStatus.SESSION_STATUS_PREPARING: return $r('app.color.accent_text');
    default: return $r('app.color.text_2');
  }
}

function rowKey(s: Session, selected: string): string {
  const sec = s.updatedAt === null ? 0 : s.updatedAt.seconds;
  const fail = turnFailed(s) ? '1' : '0';
  const sel = selected === s.sessionId ? '1' : '0';
  return s.sessionId + ':' + sec + ':' + s.status + ':' + fail + ':' + sel + ':' + s.title;
}

@Component
export struct SessionsView {
  @StorageProp(WORLD_KEY) tick: number = 0;
  @Consume('stack') stack: NavPathStack;
  @Consume('selected') selected: string;
  @State loadingOlder: boolean = false;
  @State olderFailure: string = '';

  @Builder
  row(s: Session) {
    Column({ space: 2 }) {
      Row() {
        Text(title(s)).fontSize(BODY).fontWeight(FontWeight.Medium).fontColor($r('app.color.text_1'))
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis }).layoutWeight(1)
        Text(agoText(s.updatedAt)).fontSize(TINY).fontColor($r('app.color.text_2')).margin({ left: 8 })
      }.width('100%')
      Row() {
        Text(stateWord(s)).fontSize(SMALL).fontWeight(FontWeight.Medium).fontColor(stateColor(s))
        Text(' · ' + meta(world(this.tick), s)).fontSize(SMALL).fontColor($r('app.color.text_2'))
          .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis }).layoutWeight(1)
      }.width('100%')
    }
    .padding({ left: PAD, right: PAD, top: 10, bottom: 10 })
    .width('100%')
    .backgroundColor(this.selected === s.sessionId ? $r('app.color.accent_subtle') : $r('app.color.surface_card'))
    .onClick(() => {
      this.selected = s.sessionId;
      openDetail(this.stack, 'session:' + s.sessionId);
    })
  }

  @Builder
  head(text: string) {
    SectionHeader({ text: text })
  }

  private loadOlder(): void {
    this.loadingOlder = true;
    void model.loadOlder().then((r: Outcome) => {
      this.olderFailure = r.error;
      this.loadingOlder = false;
    });
  }

  private visibleCount(): number {
    const g = world(this.tick).groups();
    return g.needsYou.length + g.working.length + g.recent.length;
  }

  build() {
    Column() {
      PageTitle({ text: t('Sessions', '会话') })
      if (this.visibleCount() === 0 && world(this.tick).next === null) {
        Text(world(this.tick).watched ? t('No sessions yet. Start one from New.', '还没有会话。可以在「派活」里开一个。')
          : t('Loading…', '加载中…'))
          .fontSize(BODY).fontColor($r('app.color.text_2')).padding(PAD).width('100%')
      } else {
        List() {
          if (world(this.tick).groups().needsYou.length > 0) {
            ListItemGroup({ header: this.head(t('Needs you', '需要你')) }) {
              ForEach(world(this.tick).groups().needsYou, (s: Session) => {
                ListItem() {
                  this.row(s)
                }
              }, (s: Session) => rowKey(s, this.selected))
            }
            .divider({ strokeWidth: 1, color: $r('app.color.divider') })
          }
          if (world(this.tick).groups().working.length > 0) {
            ListItemGroup({ header: this.head(t('Working', '进行中')) }) {
              ForEach(world(this.tick).groups().working, (s: Session) => {
                ListItem() {
                  this.row(s)
                }
              }, (s: Session) => rowKey(s, this.selected))
            }
            .divider({ strokeWidth: 1, color: $r('app.color.divider') })
          }
          if (world(this.tick).groups().recent.length > 0) {
            ListItemGroup({ header: this.head(t('Recent', '最近')) }) {
              ForEach(world(this.tick).groups().recent, (s: Session) => {
                ListItem() {
                  this.row(s)
                }
              }, (s: Session) => rowKey(s, this.selected))
            }
            .divider({ strokeWidth: 1, color: $r('app.color.divider') })
          }
          if (world(this.tick).next !== null) {
            ListItem() {
              Column({ space: 4 }) {
                Button(this.loadingOlder ? t('Loading…', '加载中…') : t('Load older sessions', '加载更早的会话'), { type: ButtonType.Normal })
                  .fontSize(SMALL).fontColor($r('app.color.accent_text')).backgroundColor(Color.Transparent)
                  .enabled(!this.loadingOlder)
                  .onClick(() => this.loadOlder())
                if (this.olderFailure !== '') {
                  Text(this.olderFailure).fontSize(SMALL).fontColor($r('app.color.error_text'))
                }
              }.width('100%').padding({ top: 4, bottom: 12 })
            }
          }
        }
        .layoutWeight(1)
        .sticky(StickyStyle.Header)
      }
    }
    .width('100%').height('100%')
    .backgroundColor($r('app.color.surface_page'))
  }
}
