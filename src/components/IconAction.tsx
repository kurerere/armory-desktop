import { Tooltip, TooltipContent, TooltipTrigger } from "@ui-sdk/solid/tooltip"
import type { JSX } from "@solidjs/web"

interface IconActionProps {
  label: string
  tip?: string
  disabled?: boolean
  unavailable?: string
  destructive?: boolean
  type?: "button" | "submit"
  render?: Parameters<typeof TooltipTrigger>[0]["render"]
  onClick?: JSX.EventHandler<HTMLButtonElement, MouseEvent>
  children: JSX.Element
}

export function IconAction(props: IconActionProps) {
  const blocked = () => Boolean(props.disabled || props.unavailable)
  return (
    <Tooltip>
      <TooltipTrigger
        class="icon-btn"
        aria-label={props.label}
        aria-disabled={blocked() ? "true" : undefined}
        data-variant={props.destructive ? "destructive" : undefined}
        render={props.type === "submit"
          ? (attrs) => <button {...attrs} type="submit" />
          : blocked() ? undefined : props.render}
        onClick={(event) => {
          if (blocked()) event.preventDefault()
          else props.onClick?.(event)
        }}
      >
        {props.children}
      </TooltipTrigger>
      <TooltipContent>{props.unavailable || props.tip || props.label}</TooltipContent>
    </Tooltip>
  )
}
