// Assigning work (the other apps' New page): an online machine, one of its projects, a coding agent it has ready,
// what to do; once started, its page opens.

import { Machine, Project } from '../core/gen/local';
import { AgentStatus } from '../core/gen/machine';
import { model, SendKey, WORLD_KEY } from '../model/AppModel';
import { World } from '../model/World';
import { agentTitle, t } from '../model/Words';
import { BODY, openDetail, PAD, PageTitle, RADIUS, SMALL } from './Style';

function world(tick: number): World {
  return model.world;
}

@Component
export struct NewTaskView {
  @StorageProp(WORLD_KEY) @Watch('onWorldChange') tick: number = 0;
  @Consume('stack') stack: NavPathStack;
  @Consume('tab') tab: number;
  @Consume('selected') selected: string;
  @State machineId: string = '';
  @State projectId: string = '';
  @State agent: string = '';
  @State prompt: string = '';
  @State busy: boolean = false;
  @State failure: string = '';
  private sendKey: SendKey = new SendKey();

  onWorldChange(): void {
    const ms = this.machines();
    if (this.machineId !== '' && ms.find((m: Machine) => m.machineId === this.machineId) === undefined) {
      this.machineId = '';
      this.projectId = '';
      this.agent = '';
      return;
    }
    if (this.projectId !== '' && this.projects().find((p: Project) => p.projectId === this.projectId) === undefined) {
      this.projectId = '';
      this.agent = '';
      return;
    }
    if (this.agent !== '' && this.agents().indexOf(this.agent) < 0) {
      this.agent = '';
    }
  }

  private machines(): Machine[] {
    return world(this.tick).machines.filter((m: Machine) => m.online);
  }

  private projects(): Project[] {
    return world(this.tick).projectsOf(this.machineId);
  }

  private agents(): string[] {
    const m = this.machines().find((x: Machine) => x.machineId === this.machineId);
    if (m === undefined || m.status === null) return [];
    const p = this.projects().find((x: Project) => x.projectId === this.projectId);
    return m.status.agents
      .filter((a: AgentStatus) => a.available && a.loggedIn && (p === undefined || p.agents.length === 0 || p.agents.indexOf(a.name) >= 0))
      .map((a: AgentStatus) => a.name);
  }

  private canStart(): boolean {
    if (this.busy || this.machineId === '' || this.projectId === '' || this.agent === '' || this.prompt.trim() === '') return false;
    if (this.machines().find((m: Machine) => m.machineId === this.machineId) === undefined) return false;
    if (this.projects().find((p: Project) => p.projectId === this.projectId) === undefined) return false;
    return this.agents().indexOf(this.agent) >= 0;
  }

  private async start(): Promise<void> {
    if (!this.canStart()) return;
    this.busy = true;
    const prompt = this.prompt.trim();
    const key = this.sendKey.of([this.machineId, this.projectId, this.agent, prompt].join('\n'));
    const r = await model.startTask(this.machineId, this.projectId, this.agent, prompt, key);
    this.busy = false;
    this.failure = r.error;
    if (r.ok() && r.sessionId !== '') {
      this.prompt = '';
      this.sendKey.taken();
      this.tab = 0;
      this.selected = r.sessionId;
      openDetail(this.stack, 'session:' + r.sessionId);
    }
  }

  @Builder
  label(text: string) {
    Text(text).fontSize(SMALL).fontWeight(FontWeight.Medium).fontColor($r('app.color.text_2')).width('100%').margin({ top: 12, bottom: 6 })
  }

  build() {
    Scroll() {
      Column() {
        PageTitle({ text: t('New task', '派活') })
        Column() {
          this.label(t('Machine', '机器'))
          if (this.machines().length === 0) {
            Text(t('No machine is online.', '没有在线的机器。')).fontSize(BODY).fontColor($r('app.color.text_2')).width('100%')
          }
          Flex({ wrap: FlexWrap.Wrap }) {
            ForEach(this.machines(), (m: Machine) => {
              Text(m.machineName).fontSize(SMALL)
                .fontWeight(m.machineId === this.machineId ? FontWeight.Medium : FontWeight.Normal)
                .padding({ left: 12, right: 12, top: 8, bottom: 8 }).borderRadius(16)
                .fontColor(m.machineId === this.machineId ? $r('app.color.accent_on_subtle') : $r('app.color.text_1'))
                .backgroundColor(m.machineId === this.machineId ? $r('app.color.accent_subtle') : $r('app.color.surface_card'))
                .border({ width: 1, color: m.machineId === this.machineId ? $r('app.color.accent') : $r('app.color.control_border') })
                .margin({ right: 8, bottom: 8 })
                .onClick(() => {
                  this.machineId = m.machineId;
                  this.projectId = '';
                  this.agent = '';
                })
            }, (m: Machine) => m.machineId + ':' + m.machineName + ':' + (m.machineId === this.machineId ? '1' : '0'))
          }
          if (this.machineId !== '') {
            this.label(t('Project', '项目'))
            Flex({ wrap: FlexWrap.Wrap }) {
              ForEach(this.projects(), (p: Project) => {
                Text(world(this.tick).projectTitle(p.machineId, p.projectId)).fontSize(SMALL)
                  .fontWeight(p.projectId === this.projectId ? FontWeight.Medium : FontWeight.Normal)
                  .padding({ left: 12, right: 12, top: 8, bottom: 8 }).borderRadius(16)
                  .fontColor(p.projectId === this.projectId ? $r('app.color.accent_on_subtle') : $r('app.color.text_1'))
                  .backgroundColor(p.projectId === this.projectId ? $r('app.color.accent_subtle') : $r('app.color.surface_card'))
                  .border({ width: 1, color: p.projectId === this.projectId ? $r('app.color.accent') : $r('app.color.control_border') })
                  .margin({ right: 8, bottom: 8 })
                  .onClick(() => {
                    this.projectId = p.projectId;
                    this.agent = '';
                  })
              }, (p: Project) => p.machineId + '/' + p.projectId + ':' + p.name + ':' + (p.projectId === this.projectId ? '1' : '0'))
            }
          }
          if (this.projectId !== '') {
            this.label(t('Agent', 'Agent'))
            if (this.agents().length === 0) {
              Text(t('No coding agent is ready on this machine.', '这台机器上没有可用的编码 agent。')).fontSize(BODY)
                .fontColor($r('app.color.text_2')).width('100%')
            }
            Flex({ wrap: FlexWrap.Wrap }) {
              ForEach(this.agents(), (a: string) => {
                Text(agentTitle(a)).fontSize(SMALL)
                  .fontWeight(a === this.agent ? FontWeight.Medium : FontWeight.Normal)
                  .padding({ left: 12, right: 12, top: 8, bottom: 8 }).borderRadius(16)
                  .fontColor(a === this.agent ? $r('app.color.accent_on_subtle') : $r('app.color.text_1'))
                  .backgroundColor(a === this.agent ? $r('app.color.accent_subtle') : $r('app.color.surface_card'))
                  .border({ width: 1, color: a === this.agent ? $r('app.color.accent') : $r('app.color.control_border') })
                  .margin({ right: 8, bottom: 8 })
                  .onClick(() => { this.agent = a; })
              }, (a: string) => a + ':' + (a === this.agent ? '1' : '0'))
            }
          }
          this.label(t('What to do', '要做的事'))
          TextArea({ placeholder: t('Describe the task', '说说要做什么'), text: this.prompt })
            .constraintSize({ minHeight: 120 }).borderRadius(RADIUS)
            .onChange((v: string) => { this.prompt = v; })
          if (this.failure !== '') {
            Text(this.failure).fontSize(SMALL).fontColor($r('app.color.error_text')).width('100%').margin({ top: 8 })
          }
          Button(this.busy ? t('Starting…', '开始中…') : t('Start', '开始'))
            .width('100%').height(44).margin({ top: 16 })
            .backgroundColor($r('app.color.accent')).fontColor($r('app.color.text_on_accent'))
            .enabled(this.canStart())
            .onClick(() => { void this.start(); })
        }.padding({ left: PAD, right: PAD, bottom: 24 })
      }
    }
    .width('100%').height('100%').align(Alignment.Top)
    .backgroundColor($r('app.color.surface_page'))
  }
}
