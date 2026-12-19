Feature: The runtime's web UI
  A person opens the runtime in a browser, gives it the runtime token, starts a
  Session of an agent and talks to it. The runtime is an Observed Environment:
  Hunt reaches it only through the browser.

  @smoke
  Scenario: Starting a Session of the echo agent and chatting with it
    Given the runtime's Sessions page is open
    Then they see the "sessions" Screen in state "token needed"
    When they open Settings
    Then they see the "settings" Screen
    When they enter the runtime token
    Then they see the "sessions" Screen in state "signed in"
    When they start a Session of the "echo" agent
    Then they see the "session" Screen in state "ready"
    When they write "Make the pricing grid responsive" in the chat
    Then the agent replies "Done. Cards reflow to one column under 480px and the suite is green."
    And they see the "session" Screen in state "replied"

  @smoke
  Scenario: Settings refuses a wrong runtime token
    Given the runtime's Sessions page is open
    Then they see the "sessions" Screen in state "token needed"
    When they open Settings
    When they enter a wrong runtime token
    Then they see the "settings" Screen in state "token invalid"
    And the start form stays disabled
