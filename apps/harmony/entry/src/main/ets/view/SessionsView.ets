// The sessions (design 02-sessions): waiting on the owner, at work, the rest; each opens its page.

import { Session } from '../core/gen/session';
import { model, WORLD_KEY } from '../model/AppModel';
import { Groups, World } from '../model/World';
import { agentTitle, agoText, failureWords, stateWord, t } from '../model/Words';
import { SessionStatus } from '../core/gen/session';
import { BODY, PAD, PageTitle, SectionHeader, SMALL, TINY } from './Style';

function world(tick: number): World {
  return model.world;
}

function title(s: Session): string {
  const x = s.title.trim();
  return x !== '' ? x : t('Untitled', '未命名');
}

function meta(w: World, s: Session): string {
  const parts: string[] = [];
  if (s.status === SessionStatus.SESSION_STATUS_CRASHED && s.progress !== null && s.progress.lastFailure !== null) {
    parts.push(failureWords(s.progress.lastFailure));
  } else if (s.status === SessionStatus.SESSION_STATUS_RUNNING || s.status === SessionStatus.SESSION_STATUS_QUEUED) {
    parts.push(agentTitle(s.agent));
  }
  parts.push(w.projectTitle(s.machineId, s.projectId));
  parts.push(w.machineName(s.machineId));
  return parts.join(' · ');
}

function stateColor(s: Session): Resource {
  switch (s.status) {
    case SessionStatus.SESSION_STATUS_WAITING_INPUT: return $r('app.color.caution_text');
    case SessionStatus.SESSION_STATUS_CRASHED: return $r('app.color.error_text');
    case SessionStatus.SESSION_STATUS_RUNNING:
    case SessionStatus.SESSION_STATUS_QUEUED:
    case SessionStatus.SESSION_STATUS_PREPARING: return $r('app.color.accent_text');
    default: return $r('app.color.text_2');
  }
}

@Component
export struct SessionsView {
  @StorageProp(WORLD_KEY) tick: number = 0;
  @Consume('stack') stack: NavPathStack;
  @Consume('selected') selected: string;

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
      this.stack.pushPathByName('session:' + s.sessionId, null);
    })
  }

  @Builder
  group(header: string, list: Session[]) {
    if (list.length > 0) {
      ListItemGroup({ header: this.head(header) }) {
        ForEach(list, (s: Session) => {
          ListItem() {
            this.row(s)
          }
        }, (s: Session) => s.sessionId + ':' + (s.updatedAt === null ? 0 : s.updatedAt.seconds) + ':' + s.status)
      }
      .divider({ strokeWidth: 1, color: $r('app.color.divider') })
    }
  }

  @Builder
  head(text: string) {
    SectionHeader({ text: text })
  }

  build() {
    Column() {
      PageTitle({ text: t('Sessions', '会话') })
      if (world(this.tick).sessions.size === 0) {
        Text(world(this.tick).watched ? t('No sessions yet. Start one from New.', '还没有会话。可以在「派活」里开一个。')
          : t('Loading…', '加载中…'))
          .fontSize(BODY).fontColor($r('app.color.text_2')).padding(PAD).width('100%')
      } else {
        List() {
          this.group(t('Needs you', '需要你'), this.groups().needsYou)
          this.group(t('Working', '进行中'), this.groups().working)
          this.group(t('Recent', '最近'), this.groups().recent)
        }
        .layoutWeight(1)
        .sticky(StickyStyle.Header)
      }
    }
    .width('100%').height('100%')
    .backgroundColor($r('app.color.surface_page'))
  }

  groups(): Groups {
    return world(this.tick).groups();
  }
}
