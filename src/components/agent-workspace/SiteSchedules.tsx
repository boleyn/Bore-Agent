import { useInputsChanged } from "@/hooks/useInputsChanged";
import { Box, Button, Flex, Heading, Input, Modal, ModalOverlay, ModalContent, ModalHeader, ModalBody, ModalCloseButton, Select, Switch, Textarea, Text } from "@chakra-ui/react";
import { DateTime } from "luxon";
import { useEffect, useRef, useState } from "react";
import type { Schedule } from "@/shared/schedules/types";
import { withAuthHeaders } from "@features/auth/client/authClient";

const labels = { active: "已启用", running: "执行中", paused: "已暂停", completed: "已完成" };

export default function SiteSchedules({ siteId, siteName }: { siteId: string; siteName: string }) {
  const [tasks, setTasks] = useState<Schedule[]>();
  const [context, setContext] = useState<{token:string; models:{id:string; label:string; reasoning?:boolean}[]; chats:{id:string; title:string}[]}>();
  const [model, setModel] = useState("");
  const promptRef = useRef<HTMLTextAreaElement>(null);
  const [prompt, setPrompt] = useState("");
  const [draft, setDraft] = useState<string>();
  const [endsOnDate, setEndsOnDate] = useState(false);
  const [unit, setUnit] = useState("weekly");
  const [frequency, setFrequency] = useState("daily");
  const [repeating, setRepeating] = useState(true);
  const [zone, setZone] = useState("UTC");
  const [firstTime, setFirstTime] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState("");
  function edit(title: string) {
    setSaveError("");
    setFrequency("daily");
    setUnit("weekly");
    setRepeating(true);
    setEndsOnDate(false);
    const now = DateTime.local();
    setZone(now.zoneName || "UTC");
    const morning = now.startOf("day").set({hour:9});
    setFirstTime((morning > now ? morning : morning.plus({days:1})).toFormat("yyyy-MM-dd'T'HH:mm"));
    setModel("");
    setPrompt(title);
    setDraft(title);
  }
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  if (useInputsChanged(siteId, attempt)) {
    setError("");
    setTasks(undefined);
  }
  useEffect(() => {
    const controller = new AbortController();

    async function load() {
      try {
        const response = await fetch("/api/schedules?" + new URLSearchParams({ siteId }), {
          headers: withAuthHeaders(), signal: controller.signal,
        });
        if (!response.ok) throw new Error();
        const data = await response.json();
        if (!Array.isArray(data.tasks)) throw new Error();
        if (!controller.signal.aborted) {
          setTasks(data.tasks);
          setContext({ token: data.token, models: data.models, chats: data.chats });
        }
      } catch {
        if (!controller.signal.aborted) setError("无法加载已安排的任务，请稍后重试。");
      }
    }
    void load();
    return () => controller.abort();
  }, [siteId, attempt]);
  return <Box as="section" mt={6}>
    <Flex justify="space-between" align="center"><Heading as="h2" size="sm">已安排的任务</Heading>
      <Button size="sm" borderRadius="full" isDisabled={!tasks || draft !== undefined} onClick={()=>edit("")}>创建任务</Button></Flex>
    <Text mt={1} mb={4} fontSize="sm" color="gray.600">按设定的任务时间自动更新你的站点</Text>
    {draft !== undefined && context && <Modal isOpen isCentered initialFocusRef={promptRef} scrollBehavior="inside" onClose={()=>{if (!saving) setDraft(undefined);}}>
      <ModalOverlay/><ModalContent mx={3} borderRadius="16px"><ModalHeader pr={12}>为 {siteName} 安排任务</ModalHeader>
      <ModalCloseButton aria-label="关闭对话框" isDisabled={saving}/><ModalBody><form key={draft} onSubmit={async event=>{
      event.preventDefault();
      if (saving) return;
      const form = new FormData(event.currentTarget);
      setSaving(true);
      setSaveError("");
      try {
        const weeklySelection = repeating && frequency === "custom" && unit === "weekly";
        const weekdays = form.getAll("weekday").map(Number);
        if (weeklySelection && !weekdays.length) throw new Error("请至少选择一个星期几。");
        const localTime = form.get("date") + "T" + form.get("time");
        const start = DateTime.fromISO(localTime, {zone});
        if (!start.isValid || start.toFormat("yyyy-MM-dd'T'HH:mm") !== localTime) {
          throw new Error("这个时间在所选时区中不存在，请调整开始时间。");
        }
        const response = await fetch("/api/schedules", {method:"POST", headers:withAuthHeaders({"Content-Type":"application/json"}),
          body:JSON.stringify({action:"create", token:context.token, chatId:form.get("chatId"), spec:{
            title:prompt.trim().split("\n")[0].slice(0,100), prompt:prompt.trim(), repeat:repeating ? frequency === "custom" ? form.get("unit") : frequency : "once",
            ...(repeating && frequency === "custom" ? {interval:Number(form.get("interval"))} : {}),
            ...(weeklySelection ? {weekdays} : {}),
            ...(form.get("model") ? {model:form.get("model")} : {}),
            ...(form.has("effort") ? {reasoningEffort:form.get("effort")} : {}),
            newChatEachRun:form.has("newChatEachRun"),
            ...(repeating && endsOnDate ? {endDate:form.get("endDate")} : {}),
            firstAt:start.toISO(), timezone:zone,
          }})});
        if (!response.ok) throw new Error((await response.json()).error || "创建任务失败");
        setDraft(undefined);
        setAttempt(n=>n+1);
      } catch(reason) { setSaveError(reason instanceof TypeError ? "连接失败，请重试。" : reason instanceof Error ? reason.message : "创建任务失败"); }
      finally { setSaving(false); }
    }}>
      <Flex as="fieldset" mb={5} disabled={saving} direction="column" gap={2}>
        <Textarea ref={promptRef} aria-label="任务说明" placeholder="说明…" value={prompt} onChange={event=>setPrompt(event.target.value)} required maxLength={4000}/>
        <label>关联对话<Select name="chatId" required>{context.chats.map(chat=><option key={chat.id} value={chat.id}>{chat.title}</option>)}</Select></label>
        {!context.chats.length && <Text fontSize="sm">请先在站点项目中保存一段对话。</Text>}
        <Flex align="center" justify="space-between"><label htmlFor="site-task-repeat">重复执行任务</label>
          <Switch id="site-task-repeat" isChecked={repeating} onChange={event=>setRepeating(event.target.checked)}/></Flex>
        <label hidden={!repeating}>频率<Select value={frequency} onChange={event=>setFrequency(event.target.value)}><option value="daily">每天</option><option value="weekdays">工作日</option><option value="weekly">每周</option><option value="monthly">每月</option><option value="custom">自定义</option></Select></label>
        {repeating && frequency === "custom" && <Flex gap={2}>
          <label>重复<Select name="unit" value={unit} onChange={event=>setUnit(event.target.value)}><option value="hourly">每小时</option><option value="daily">每天</option><option value="weekly">每周</option><option value="monthly">每月</option><option value="yearly">每年</option></Select></label>
          <label>每隔<Input name="interval" type="number" defaultValue={1} min={1} max={999} step={1} required/></label>
        </Flex>}
        {repeating && frequency === "custom" && unit === "weekly" && <fieldset><legend>星期几</legend>
          <Flex gap={2} wrap="wrap">{["一","二","三","四","五","六","日"].map((day,index)=><label key={day}>
            <input type="checkbox" name="weekday" value={index+1} defaultChecked/> 星期{day}
          </label>)}</Flex></fieldset>}
        <label>{repeating ? "首次运行日期" : "日期"}<Input type="date" defaultValue={firstTime.split("T")[0]} name="date" required/></label>
        <label>{repeating ? "时间" : "开始时间"}<Input type="time" defaultValue={firstTime.split("T")[1]} name="time" required/></label>
        {repeating && <label>结束重复<Select value={endsOnDate ? "date" : "never"} onChange={event=>setEndsOnDate(event.target.value === "date")}>
          <option value="never">永不</option><option value="date">指定日期</option>
        </Select></label>}
        {repeating && endsOnDate && <label>结束日期<Input type="date" name="endDate" required/></label>}
        <details><summary>高级</summary>
          <label>时区<Select value={zone} onChange={event=>setZone(event.target.value)}>
            {[...new Set([Intl.DateTimeFormat().resolvedOptions().timeZone, "UTC", ...(Intl.supportedValuesOf?.("timeZone") ?? [])])].map(name=><option key={name} value={name}>{name}</option>)}
          </Select></label>
          <Flex align="center" justify="space-between" mt={2}><label htmlFor="site-task-new-chat">每次运行时都开启新聊天</label>
            <Switch id="site-task-new-chat" name="newChatEachRun"/></Flex>
          <label>模型<Select name="model" value={model} onChange={event=>setModel(event.target.value)}>
            <option value="">默认模型</option>
            {context.models.map(model=><option key={model.id} value={model.id}>{model.label}</option>)}
          </Select></label>
          <label>强度<Select key={model} aria-label="推理强度" name="effort" defaultValue="medium" isDisabled={!context.models.find(option=>option.id===model)?.reasoning}>
            <option value="low">低</option><option value="medium">中</option><option value="high">高</option>
          </Select></label>
        </details>
        {saveError && <Text role="alert">{saveError}</Text>}
        <Flex gap={2}><Button type="submit" size="sm" isLoading={saving} isDisabled={!context.chats.length || !prompt.trim()}>创建</Button>
          <Button size="sm" onClick={()=>setDraft(undefined)}>取消</Button></Flex>
      </Flex>
    </form></ModalBody></ModalContent></Modal>}
    {error ? <Flex align="center" gap={2}><Text role="alert">{error}</Text><Button size="sm" onClick={() => setAttempt(n => n + 1)}>重试</Button></Flex>
      : !tasks ? <Text role="status">正在加载已安排的任务…</Text>
      : !tasks.length ? <Flex direction="column" align="start" gap={2}><Button size="sm" variant="ghost" onClick={()=>edit("")}>试用已安排的任务</Button>
          {["保持活动信息最新","刷新仪表板数据","进行促销活动"].map(title=><Button key={title} size="sm" variant="outline" isDisabled={draft !== undefined} onClick={()=>edit(title)}>{title}</Button>)}</Flex>
      : <Box as="ul" listStyleType="none">{tasks.map(task => <Box as="li" key={task._id} py={3} borderBottomWidth="1px">
        <Flex align="baseline" justify="space-between" gap={3}><Text overflowWrap="anywhere">{task.title}</Text><Text flexShrink={0} fontSize="sm">{labels[task.state]}</Text></Flex>
        {task.state === "active" && <Text fontSize="sm" color="gray.600">下次运行 {new Date(task.nextAt).toLocaleString("zh-CN", { timeZone: task.timezone, timeZoneName: "short" })}</Text>}
      </Box>)}</Box>}
  </Box>;
}
