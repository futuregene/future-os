# FutureOS Council

[中文](council.zh-CN.md) · [Design and development](../design/council.md)

**Hand off the work. Keep your time.** Council brings decisions from different projects together. Choose the cover or set the direction yourself. Let the assistant gather material, prepare a draft and check it.

## First visit

Sign in, open **Settings → Council**, choose the work computer and enable Council. On a phone, open the paired computer’s settings. Opening settings alone never starts a scan.

### The green dot and the start page

A **green dot** beside Council at the top left means there are new briefs this device hasn't shown yet. On a phone, look for Council in the conversation list. Opening Today or the full brief list clears the dot without answering anything. Visiting settings or projects alone doesn't clear it. The dot refreshes with the work computer's status, not by instant push. Your phone and desktop track views separately.

**Settings → Council** has these two independent switches, both off by default:

- **Open Council on startup** opens the selected computer’s Council on the next normal launch of this device. On a phone, connect to that computer. Council won't interrupt a conversation opened from a notification, take over after you start typing or redirect you to a different computer if the target is unavailable.
- **Organize conversations automatically** checks a batch of ordinary conversations started outside Council about every 15 minutes after the first history scan completes, while your work computer is online and signed in. For example, an explicit reference to “Project MeadowLark” can add a conversation to MeadowLark or create the project if the name is clear and there is no match. This runs on the work computer without sending messages or moving files. By default, no model is called. Turning it off stops future filing but keeps the projects.

A single clear request in a finished exchange is enough for the next pass. Uncertain cases can wait for more input. Assigned conversations can get updated workstreams, but never switch projects automatically. Conversations you removed stay out. It skips active conversations and unanswered questions. Default filing also skips lengthy histories and uncertain matches. If you skipped the initial scan, rescan from Projects to complete it. You can also review suggestions manually.

### Create a project and find earlier conversations

Choose **Council → Projects → New project**. A name is enough. A goal like “Print a magazine of spring hikes” gives the classifier a clue even when an earlier chat only says “Check the trail map.” Saving does not start a scan.

1. **Earlier conversations:** Open the project and choose **Find related conversations**. Confirm to replace the previous suggestions. Review each page of matching unarchived, unassigned conversations. Check the destination and confirm the ones you want. Active conversations and unanswered questions may be unavailable. You can also assign an unassigned conversation manually.
2. **Future conversations:** Turn on **Organize conversations automatically** under Settings → Council. This covers all projects on the work computer, not just this one. Earlier misses can be reconsidered. Conversations in the current targeted list wait for your review. Paused projects and projects with memory records do not accept automatic additions.
3. **Correct a match:** Open the conversation and change its project membership. Files and history stay in place. Search again after renaming a project or changing its goal.

### Optional: use Decider to choose between options

Read the notice under **Settings → Council → Decider** and confirm to enable. It is off by default. For matching, your work computer sends selected workspace labels, conversation titles, excerpts from your requests, project names, goals, descriptions and workstream names to the Future platform. For routing suggestions and automatic model selection, this can also include a draft excerpt, stage and candidate model names. **This uses account credits.** Keep it off if these details should stay on your computer. Tool output, assistant replies and project memory bodies aren't classification inputs.

Decider chooses among existing options or abstains. It can help find conversations, identify workstreams, suggest a destination or suggest continuing a conversation. Suggestions alone do not dispatch work. Enabling it doesn’t enable automatic filing or change fixed or existing conversation models. Disabling Council or signing out turns this option off. Turning it off stops new requests but can't recall data already sent.

### Optional: let a local model organize conversations

The default groups conversations by matching text. The work computer can also [use a local model](../design/council.md#let-a-local-model-decide-project-membership) to recognize the same work described in different ways. It starts with the workspace, title and your first two meaningful requests. It can read more excerpts from your messages. Assistant replies are not classification evidence. The first scan offers suggestions only. If automatic filing is also enabled, subsequent passes can use existing projects, create new ones or defer. Check the first results before enabling automatic filing: the model can make mistakes.

This is independent of your coordinator model. Use only a trusted local service for these excerpts. If inference fails, retry the initial scan. Background filing will not substitute a different strategy and write its decisions.

### Review your projects first

The first visit on this computer starts with **Organizing conversation history**. Council walks the available ordinary conversations across workspaces. Your work computer groups them locally using workspace, title and up to two of your first meaningful requests. Repetitions, automatic notices and a bare “continue” don’t count. By default, this uses no external model or credits. With Decider enabled, confirm before starting a platform-assisted scan. Pairing another phone does not require another scan.

- **Progress:** The counters show processed conversations and distinct meaningful user messages read. Long conversations use excerpts from the beginning, middle and end. Excluded conversations, partial reads and read failures are reported separately. Council does not read the bodies of deleted, archived or inaccessible conversations.
- **Results:** Projects opens automatically when the scan finishes. Existing projects remain in place. Page through the suggestions. “One more proof” and “Those two printers” might both discuss the spring issue. Different wording can lead to separate suggestions. Large topics are also divided into batches of up to 32 conversations. Further batches can join the same project.
- **Your choice:** Rename a group, uncheck unrelated conversations, then choose **Create project** and confirm. If a suggestion matches an existing project name, review it and add the conversations there instead. Original conversations and files stay where they are. Already assigned conversations are not reassigned. Busy, waiting or unverified conversations are read-only. Stale suggestions are hidden or refused.
- **Come back later:** Skip to Today and rescan from Projects whenever you like. Turning Council off clears suggestions, not confirmed projects.

On your first visit to Today, tips highlight one control at a time. Go forward, back or skip. Replay via **?** on either desktop or **⋯ → Council guide** on mobile. Tips never send messages or start work.

### Find a conversation by workstream

Open a project and choose a workstream under its name to filter conversations, decisions and results. A discussion about printing a cover can appear under both Cover and Print. All counts it once. Filters never answer a question or move a conversation.

- Open **Manage workstreams** to create, rename or remove a workstream. Removing one keeps the conversations.
- Open a conversation in the project to select several workstreams or clear them all. Saved choices take precedence until you restore automatic filing for that conversation. If background filing is off, it won't reclassify immediately.

### Try a practice brief

When connected with no outstanding briefs, approvals or results to review, look for three cards marked **Example**. Try changing the print run from 100 to 600 copies. Pick a printer to see the tradeoff. Nothing is sent, ordered or added to your workload. Choose **Hide examples** or **Show examples** at any time on that page.

## Start with one request

Try “Compare the two print quotes for the spring issue. Show me the differences first. Don’t order anything.” You can dictate with your keyboard and check the text before sending. Choose how you want to work:

| I want to… | What to do |
|---|---|
| Remember an idea for later | Save the idea. Nothing starts. |
| Think it through together | Explore. Discuss options without letting the assistant make changes. |
| Have the assistant do something | Delegate once. Explain what you want to receive and how to tell it is ready. |
| Keep an eye on something | Draft a responsibility. Check the scope and end date before activating it. |

To continue an earlier discussion, select the project and conversation. If neither fits, start fresh. To use existing files, choose their workspace. Before referencing briefs from other projects, confirm which titles you want to share and who should receive them. A reference does not share the whole project.

## One brief, one decision

Today highlights decisions and invitations to create together. Use All to search, filter or find briefs you snoozed. Review one at a time to focus. You don’t have to respond to every invitation.

1. Open a brief. Review the original request, why a decision matters now and the trade-offs. If you need more context, open the source conversation.
2. Use **Back to brief** to return to the same question with your selection and note. If another device answered or the question changed, check the new information before responding.
3. When an estimate is available, try changing the conditions. Suppose one printer charges 120 plus 5 per copy and another charges 600 plus 3 per copy. The first saves 280 at 100 copies; the second saves 720 at 600. Expand the source and calculations to check whether shipping is included. **Exploring never chooses an option or places an order.** Include your desired quantity in the note.
4. Choose, check the destination and submit. You don’t need to type “yes.” Requests to access files or use tools still need separate approval in the original conversation.

### How do I pick up where I left off?

- **The same question is still open:** Choose **Back to brief** in the conversation. Your place in this batch, choices, note and estimate stay with the brief. If you quit and reopen the app, look for your saved draft on that device. The scroll position and estimate may reset.
- **A new question appeared in the conversation:** Answer it or add a note to your choice. Don’t mark the question as needing rework. It isn’t a finished result.
- **The request didn’t go through:** The conversation may have moved to another project, or another device may have changed it. Refresh and check the computer, project and conversation before deciding whether to submit again. If the versions differ, update both devices. A new assignment can’t skip an unanswered question.

## Auto-reply and continue work

In **Settings → Council → AI brief review**, select one active project and an available Future reviewer, such as GPT-6.3 Astra if listed. This is off by default, separate from Decider and tool approvals. Only new work assigned through Council after opt-in qualifies. Existing briefs stay yours.

- **Auto-reply and execute:** Delegate both the stage and the assignment. State the task and what counts as success. For example, request a local draft with headings and sections. If the conversation asks whether to use Markdown or plain text and the reviewer is confident and passes the checks, Council sends its choice. **You don’t need to accept or send anything.** The original conversation continues writing the draft using its own model and existing workspace tool permissions. This mode also shares the checked assignment and acceptance criteria with the reviewer.
- **Formatting only:** Choose short or detailed reports, or paragraphs or bullet points. The next turn has no tools. This never upgrades to execution automatically.
- **Suggest only:** You choose, edit and send the reply. Copying into a draft never sends it.

Execution accepts five standard single-choice questions: the two formatting choices above, tests or implementation first, local draft format, and list or grid layout for a local prototype. Exploration, read-only work, non-delegated work and missing acceptance criteria don’t qualify. This setting cannot approve other decisions, payments, external sends, publishing, deletion or permission requests. Existing tool approvals still apply.

Keep the work computer online. There is at most one automatic answer per assignment. After queuing, you have at least 60 seconds to stop it. Use the stop button to intervene; editing a draft alone doesn’t stop it. Queued answers expire after 15 minutes. A handoff isn’t completion. Open the original conversation to see the result. If delivery is uncertain, check before sending anything again.

The reviewer receives checked question titles, context and options, not the transcript. Set a daily limit of 1–30 attempts, resetting at midnight UTC. Failed attempts count and are not automatically retried. Review and follow-up may incur separate charges.

**Learn preferences** is optional. Only your own single-choice answers without extra text and explicitly endorsed automatic answers count. The reviewer gets counts for the same project and category only. Silence is not approval. Preferences cannot grant permission. Negative feedback switches automatic replies for the project back to suggestions. It cannot recall an answer or undo completed work. Turning off learning or review clears saved preferences.

## Follow progress and use results

Activity shows work in progress. Received only means the request got through. If delivery is uncertain, refresh first. **Don’t send a second copy.** Drafts stay on this device while offline. They do not automatically sync between devices.

Open a result and check the request and version. When two previews are available, compare them. If there’s no preview, check attachments in the conversation or ask for a version you can try. Feedback stays with that version. It does not start edits or publish anything. Accept only the version you actually reviewed.

## Choose how to work together

- **Projects:** Write down the goal and choose which stages to lead and which to delegate. Conversations in different folders can belong to the same project.
- **Memory:** Save decisions for next time. Suggested notes take effect only after you confirm them. Local-only notes stay off paired devices. Forgetting a note does not erase past conversations or sent messages.
- **Ongoing checks:** Set what to watch, how often you need a report and when to stop. No report is not an all-clear. Writing a requirement does not schedule an automatic check. Pausing a project pauses its active checks and blocks new assignments. It does not undo previous actions or stop independent schedules. Resume checks separately.
- **Work settings:** Keep the default assistant or choose different ones to plan, produce and review work. Check where a suggested improvement came from and what it will change before adopting it. You can withdraw it without changing completed work.

## Choose models for different work

Open **Settings → Council**. The gear on either desktop opens that tab. On mobile, **⋯ → Council settings** opens the same settings on the selected computer. Check the work computer shown at the top and choose from its available models. Saving affects new conversations only.

- **Fixed** uses the coordinator (called the default model on mobile), or the computer default when unset.
- **Suggest** recommends a model for the phase without switching from your default unless you choose it.
- **Assign by phase** lets you choose separate models for planning, implementation and review. A quick pick enables Automatic and replaces the candidates for that phase. Automatic normally uses the first eligible model for that phase. With Decider enabled it can pick among eligible candidates for new work. If no choice is returned the configured order applies. If none qualify, the coordinator is not a fallback. Check the other two phases before saving.

Expand advanced settings for multiple candidates or local-only restrictions, then save your choices. Setting three roles does not run all three models on every request.

## Want to avoid repeating a mistake?

Open **Settings → Council**, choose the option to suggest improvements and save. For example, if you sent two proofs back for changes, Council may ask whether the assistant should check each requirement against the current proof before handing it over. Look at how many assignments led to the suggestion and decide whether to try it. Choose observation instead if you only want to record results.

The change affects only new work in the same project and stage. It stops after six attempts or 30 days, whichever comes first, or sooner if there is rework, a failure or an interruption. You can withdraw it at any time. It cannot publish a result, change your requirements or apply itself to other projects.

## Troubleshooting

- **Council is missing:** Check which computer is selected, sign-in, the setting and whether both devices are up to date.
- **Cannot send:** Check the connection, whether another device has control and whether the project is paused. Taking control does not resend anything.
- **Only some items appear:** Select the project and refresh, or check the conversation. Search covers loaded items only. An absent item is not necessarily finished.
- **A check expired:** Revise the draft and choose a new end date to continue, or end it. You can still pause other checks.
- **A remote read stopped:** Check that the selected computer is still signed into your account and Council is on. Open the item again. Don’t send another copy of the request.
- **Cannot continue a conversation:** If ownership or access to project material changed, start a new conversation in the right project. Don’t copy private material from the previous one.
