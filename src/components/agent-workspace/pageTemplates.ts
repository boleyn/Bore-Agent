import { BookOpen, Calendar, ChartColumn, ClipboardList, GraduationCap, NotebookPen, Pencil, PenTool, Plane, Target, Wallet } from "lucide-react";

export const templates = [
  { name:"页面使用指南", pageTitle:"页面入门指南", body:"试着把这页变成一份旅行计划，边写边熟悉资料空间。\n\n## 开始使用\n\n- [ ] 把页面标题改成目的地，在正文里写下出发日期。\n- [ ] 在桌面端点击「保存」，另起一行输入 /page 并按回车，创建一个记录住宿备选的子页面。\n- [ ] 用右上角的「分享」邀请同行的人查看行程。\n\n## 在聊天中使用页面\n\n另起一行输入 @ChatGPT 和你的问题，按回车即可带着页面内容打开聊天。也可以点击「在聊天中引用」。如果只想讨论某一天的安排，先选中那段文字，再点击「引用选中文字」。\n\n## 试着问问 ChatGPT\n\n- 根据这份行程，列出出发前需要确认的三件事。\n- 把每天的计划整理成表格，标出仍然缺少的信息。", icon:GraduationCap, color:"#008cff" },
  { name:"待办事项清单", body:"## 今天\n\n### 首要任务\n\n- [ ] 进行推进系统测试\n- [ ] 验证航线计算结果\n- [ ] 检查燃料箱\n\n### 如果时间允许\n\n- [ ] 检查辐射防护罩\n- [ ] 测试通信系统\n- [ ] 撰写状态报告", icon:NotebookPen, color:"#14b95d" },
  { name:"项目跟踪表", body:"## 🔴 需要立即处理\n\n- 发布前通信系统测试\n\n## ⛰️ 里程碑\n\n| 里程碑 | 状态 |\n| --- | --- |\n| ☐ 项目简介 | 已完成 |\n| ☐ 原型评审 | 处理中 |\n| ☐ 发布准备 | 即将开始 |", icon:ChartColumn, color:"#168cff" },
  { name:"Trip planner", body:"Travelers: Maya and Sam\nPace: One main activity a day\n\n🧭 The plan\n\nPlan two nights near a mountain observatory.", icon:Plane, color:"#168cff" },
  { name:"Weekly planner", body:"🎯 Priorities\n\n- [ ] Confirm plans\n- [ ] Review progress\n\n📅 Schedule", icon:Calendar, color:"#d26e69" },
  { name:"Budget tracker", body:"Monthly budget\n\nIncome\n\nExpenses\n\nSavings goals", icon:Wallet, color:"#1a995e" },
  { name:"Apartment hunter", body:"Apartment shortlist\n\nAddress and neighborhood\nMonthly rent and utilities\nViewing date\n\nQuestions for the landlord", icon:ClipboardList, color:"#168cff" },
  { name:"Personal goals", body:"My goals\n\nGoal\nWhy it matters\nNext step\n\nWeekly reflection", icon:Target, color:"#14b95d" },
  { name:"周报", body:"## 本周进展\n\n- 已完成的工作\n\n## 风险与阻碍\n\n- 需要协调的事项\n\n## 下周计划\n\n- [ ] 优先任务", icon:PenTool, color:"#fe5899" },
  { name:"反馈跟踪表", body:"## 待处理反馈\n\n| 反馈内容 | 来源 | 负责人 | 处理状态 |\n| --- | --- | --- | --- |\n|  |  |  | 待处理 |\n|  |  |  | 待处理 |\n\n## 后续跟进\n\n- [ ] 确认反馈处理结果", icon:Pencil, color:"#ff4444" },
  { name:"更新日志", body:"版本与日期\n\n新增功能\n\n改进\n\n问题修复", icon:BookOpen, color:"#168cff" },
  { name:"Feature backlog", body:"Feature requests\n\nUser need\nPriority\nOwner\n\nNext steps", icon:ClipboardList, color:"#168cff" },
  { name:"Learning plan", body:"Learning objective\n\nTopics to explore\nResources\nPractice activities\n\nProgress review", icon:BookOpen, color:"#14b95d" },
  { name:"Event Plan", body:"Event overview\n\nDate and venue\nGuests\nAgenda\n\nPreparation checklist", icon:Calendar, color:"#d26e69" },
];
